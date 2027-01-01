//! Opt-in goal turns. Only the delivery made by start/resume or by a settled
//! goal turn can arm the next turn. Session history is never a work queue.

use rig_harness::prelude::*;
use rig_harness::rig_ecs::session_log::Reset;

#[cfg(test)]
mod tests;

const USAGE: &str =
    "/goal start [--turns N] <objective> | status | pause | resume [--turns N] | clear";
const DEFAULT_LIMIT: u8 = 8;
const LIMITS: std::ops::RangeInclusive<u8> = 1..=100;
const MAX_OBJECTIVE: usize = 8192;

#[derive(Default)]
pub struct GoalPlugin;

impl Plugin for GoalPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<Goal>()
            .register_required_components::<Agent, Goal>()
            .add_command("goal", USAGE, command)
            .add_observer(delivered)
            .add_observer(settled)
            .add_observer(stopped)
            .add_systems(
                AgentPass,
                guard
                    .in_set(Stage::Gate)
                    .after(CommandSystems)
                    .after(AskSystems),
            );
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flight {
    Pending(Entity),
    Running(Entity),
}

/// Forks start empty. A restored goal keeps its progress but has no live
/// authorization to send another message until the user explicitly resumes.
#[derive(Component, Reflect, Default, Debug)]
#[reflect(Component, Saved(Reset), Default)]
struct Goal {
    objective: String,
    limit: u8,
    used: u8,
    complete: bool,
    reason: String,
    #[reflect(ignore)]
    live: Option<Flight>,
}

impl Goal {
    fn status(&self) -> String {
        if self.objective.is_empty() {
            return format!("No goal. {USAGE}");
        }
        let state = match (self.live, self.complete) {
            (Some(_), _) => "active",
            (None, true) => "complete (agent-reported)",
            (None, false) => "paused",
        };
        let reason = if self.live.is_some() {
            ""
        } else {
            &self.reason
        };
        format!(
            "Goal {state} ({}/{} goal turns): {}\n{reason}",
            self.used, self.limit, self.objective
        )
    }

    fn pause(&mut self, reason: &str) {
        self.live = None;
        self.reason = reason.chars().take(1024).collect();
    }

    fn send(&mut self, agent: Entity, commands: &mut Commands) {
        if !LIMITS.contains(&self.limit) || self.used >= self.limit {
            self.pause("Goal turn limit reached. Use /goal resume to authorize another batch.");
            return;
        }
        self.used += 1;
        let text = format!(
            "Continue the user's goal (goal turn {}/{}):\n{}\n\n\
             Check prior work, make concrete progress and verify the result. For independent work, \
             use parallel worker batches when useful, respecting project limits, routing and file ownership. \
             Do not start nested goals. Follow all user instructions, permissions and safety gates. \
             Never assume approval. Stop for user input, a blocker or approval. End with exactly one line:\n\
             GOAL_COMPLETE: concrete verification evidence covering the whole objective\n\
             GOAL_BLOCKED: blocker or approval needed from the user\n\
             GOAL_CONTINUE: progress and next actionable step",
            self.used, self.limit, self.objective
        );
        let message = Incoming::new(text, DeliveryMode::Queue)
            .with_author(Author::plugin("goal"))
            .literal();
        let id = commands.spawn((message, ForAgent(agent))).id();
        self.live = Some(Flight::Pending(id));
        self.reason = "Session restored. Use /goal resume to authorize more turns.".into();
    }
}

fn split(text: &str) -> (&str, &str) {
    match text.split_once(char::is_whitespace) {
        Some((word, rest)) => (word, rest.trim_start()),
        None => (text, ""),
    }
}

fn budget(text: &str, default: u8) -> Result<(u8, &str), &'static str> {
    let (option, rest) = split(text);
    let (limit, objective) = match option {
        "--turns" => {
            let (number, rest) = split(rest);
            (number.parse().ok(), rest)
        }
        word if word.starts_with("--") => return Err(USAGE),
        _ => (Some(default), text),
    };
    match limit {
        Some(n) if LIMITS.contains(&n) => Ok((n, objective)),
        _ => Err("--turns needs a number from 1 to 100"),
    }
}

fn activate(goal: &mut Goal, action: &str, args: &str) -> Result<(), &'static str> {
    let limit = match action {
        "start" if !goal.objective.is_empty() => {
            return Err("Use /goal clear before replacing a goal.");
        }
        "start" => {
            let (limit, objective) = budget(args, DEFAULT_LIMIT)?;
            if objective.is_empty() || objective.len() > MAX_OBJECTIVE {
                return Err("/goal start needs an objective of 1 to 8192 bytes.");
            }
            goal.objective = objective.to_owned();
            limit
        }
        "resume" if goal.live.is_some() || goal.complete || goal.objective.is_empty() => {
            return Err("Only a paused goal can be resumed.");
        }
        "resume" => {
            let (limit, rest) = budget(args, goal.limit)?;
            if !rest.is_empty() || goal.objective.len() > MAX_OBJECTIVE {
                return Err(USAGE);
            }
            limit
        }
        _ => return Err(USAGE),
    };
    goal.used = 0;
    goal.limit = limit;
    Ok(())
}

fn command(
    In(args): In<CommandArgs>,
    mut agents: Query<(&mut Goal, Has<ActiveTurn>), Without<SpawnedBy>>,
    mut commands: Commands,
    mut notices: MessageWriter<Notice>,
) {
    let agent = args.agent;
    let Ok((mut goal, busy)) = agents.get_mut(agent) else {
        notices.write(Notice::error(agent, "Goals require a root agent."));
        return;
    };
    let result = match split(args.args.trim()) {
        ("" | "status", "") => Ok(()),
        ("clear", "") => {
            *goal = Goal::default();
            Ok(())
        }
        ("pause", "") if goal.live.is_some() => {
            goal.pause("Paused by user. This does not cancel an already running turn.");
            Ok(())
        }
        ("pause", "") => Err("No active goal."),
        ("start" | "resume", _) if busy => Err("Wait for the current turn to finish first."),
        (action, text) => {
            activate(&mut goal, action, text).map(|()| goal.send(agent, &mut commands))
        }
    };
    notices.write(match result {
        Ok(()) => Notice::info(agent, goal.status()),
        Err(why) => Notice::error(agent, why),
    });
}

/// Slash commands may have revoked a delivery between its spawn and Gate.
/// Never accept restored, redirected or superseded goal prompts as new work.
fn guard(
    mut messages: Query<
        (Entity, &Incoming, &ForAgent, &mut Decision, Has<Restored>),
        (ReadyToStart, IncomingMessages),
    >,
    agents: Query<&Goal, (Without<ActiveTurn>, Without<SpawnedBy>)>,
) {
    for (id, message, owner, mut decision, restored) in &mut messages {
        if message.author != Author::plugin("goal") {
            continue;
        }
        let authorized = agents
            .get(owner.0)
            .is_ok_and(|goal| goal.live == Some(Flight::Pending(id)));
        if restored || !authorized {
            decision.decide(Decider::plugin("goal"), Resolution::custom("inactive goal"));
        }
    }
}

fn delivered(
    event: On<Add<DeliveredIn>>,
    messages: Query<(&ForAgent, &DeliveredIn, &Incoming)>,
    mut agents: Query<&mut Goal, Without<SpawnedBy>>,
) {
    let Ok((owner, turn, message)) = messages.get(event.entity) else {
        return;
    };
    let Ok(mut goal) = agents.get_mut(owner.0) else {
        return;
    };
    if goal.live == Some(Flight::Pending(event.entity)) {
        goal.live = Some(Flight::Running(turn.0));
    } else if goal.live.is_some() && message.author.kind == AuthorKind::User {
        goal.pause("User input took priority. Use /goal resume to continue.");
    }
}

fn stopped(event: On<StopReached>, mut agents: Query<&mut Goal>) {
    if let Ok(mut goal) = agents.get_mut(event.event_target())
        && goal.live.is_some()
    {
        goal.pause("Stopped. Use /goal resume to continue.");
    }
}

fn settled(
    event: On<Add<Settled>>,
    effects: Query<(&ForAgent, Option<&TurnOutcome>)>,
    mut agents: Query<&mut Goal, Without<SpawnedBy>>,
    mut commands: Commands,
    mut notices: MessageWriter<Notice>,
) {
    let Ok((owner, outcome)) = effects.get(event.entity) else {
        return;
    };
    let Ok(mut goal) = agents.get_mut(owner.0) else {
        return;
    };
    match goal.live {
        Some(Flight::Pending(id)) if id == event.entity => {
            goal.pause("Goal delivery did not start a turn.")
        }
        Some(Flight::Running(id)) if id == event.entity => match outcome {
            Some(TurnOutcome::Answered(answer)) => {
                let text = answer.final_answer();
                match classify(text.as_deref().map_or("", |s| s)) {
                    Verdict::Complete(evidence) => {
                        goal.pause(evidence);
                        goal.complete = true;
                    }
                    Verdict::Pause(why) => goal.pause(why),
                    Verdict::Continue => goal.send(owner.0, &mut commands),
                }
            }
            Some(TurnOutcome::Failed(_)) => goal.pause("Goal turn failed."),
            _ => goal.pause("Goal turn stopped."),
        },
        _ => return,
    }
    if goal.live.is_none() {
        notices.write(Notice::info(owner.0, goal.status()));
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Verdict<'a> {
    Complete(&'a str),
    Pause(&'a str),
    Continue,
}

fn classify(text: &str) -> Verdict<'_> {
    let text = text.trim();
    let Some(last) = text.lines().next_back().map(str::trim) else {
        return Verdict::Pause("No final answer.");
    };
    if text.ends_with(['?', '？']) {
        return Verdict::Pause("The agent asked a question.");
    }
    if text
        .lines()
        .rev()
        .skip(1)
        .any(|line| line.trim_start().to_ascii_lowercase().starts_with("goal_"))
    {
        return Verdict::Pause("Ambiguous goal outcome.");
    }
    for line in text.lines().map(str::trim) {
        if let Some(reason) = line.strip_prefix("GOAL_BLOCKED:").map(str::trim)
            && !reason.is_empty()
        {
            return Verdict::Pause(reason);
        }
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("blocked:")
            || lower.starts_with("blocker:")
            || lower.starts_with("goal_blocked")
            || [
                "need approval",
                "need your approval",
                "approval required",
                "approval needed",
                "awaiting approval",
                "need your permission",
                "i'm blocked",
                "i am blocked",
                "cannot proceed",
                "can't proceed",
            ]
            .iter()
            .any(|phrase| lower.contains(phrase))
        {
            return Verdict::Pause("The agent reported a blocker or needs approval.");
        }
    }
    if let Some(evidence) = last.strip_prefix("GOAL_COMPLETE:").map(str::trim)
        && has_evidence(evidence)
    {
        return Verdict::Complete(evidence);
    }
    if last
        .strip_prefix("GOAL_CONTINUE:")
        .is_some_and(|step| !step.trim().is_empty())
    {
        return Verdict::Continue;
    }
    if last.to_ascii_lowercase().starts_with("goal_") {
        return Verdict::Pause("Missing evidence or malformed goal outcome.");
    }
    Verdict::Continue
}

// This rejects empty assertions and echoed instructions. It cannot validate
// the claim itself; the user can inspect the report and the tool transcript.
fn has_evidence(evidence: &str) -> bool {
    let words = evidence
        .trim_matches(|c: char| !c.is_alphanumeric())
        .to_ascii_lowercase();
    !matches!(
        words.as_str(),
        "" | "done"
            | "ok"
            | "yes"
            | "complete"
            | "completed"
            | "verified"
            | "success"
            | "goal complete"
            | "all done"
            | "n/a"
            | "na"
            | "none"
            | "unknown"
            | "todo"
            | "tbd"
            | "no evidence"
            | "evidence"
            | "evidence here"
            | "verification evidence"
            | "concrete verification evidence covering the whole objective"
    )
}
