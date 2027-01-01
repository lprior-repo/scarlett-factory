use super::*;
use bevy_time::TimeUpdateStrategy;
use rig_core::Model;
use rig_core::catalog::Catalog;
use rig_core::operation::Completion;
use rig_core::serve::ErasedHandler;
use rig_core::serve::adapters::ModelAdapter;
use rig_core::test_utils::{MockRuntime, MockScript, MockStreamEvent};
use rig_harness::rig_ecs::{effects::Handler, session_log::SessionStore};
use rig_harness::rig_memory::MemoryStore;
use std::time::{Duration, Instant};

struct Session {
    app: App,
    agent: Entity,
    model: Model<MockScript, MockRuntime>,
}

impl Session {
    fn new(answers: &[&str]) -> Self {
        Self::open(&MemoryStore::default(), answers)
    }

    fn open(store: &MemoryStore, answers: &[&str]) -> Self {
        let model = Model::from_stream_turns(answers.iter().map(|answer| {
            [
                MockStreamEvent::text(*answer),
                MockStreamEvent::final_response_with_default_usage(),
            ]
        }));
        Self::with_model(store, model)
    }

    fn with_model(store: &MemoryStore, model: Model<MockScript, MockRuntime>) -> Self {
        // Only the model metadata comes from the catalog. The handler is entirely local.
        let spec = Catalog::builtin()
            .resolve("deepseek/deepseek-flash")
            .unwrap()
            .shared();
        let handler = Handler(ErasedHandler::new(ModelAdapter::<Completion>::new(
            spec.reference(),
            model.clone(),
        )));
        let connection = Connection { spec, handler };
        let mut app = App::new();
        app.insert_resource(SessionStore::new(store.clone()))
            .add_plugins((
                TaskPoolPlugin::default(),
                AgentPlugin,
                SessionLogPlugin,
                GoalPlugin,
            ))
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                20,
            )))
            .add_observer(move |added: On<Add<Agent>>, mut commands: Commands| {
                commands.entity(added.entity).insert(connection.clone());
            });
        app.finish();
        app.update();
        let mut agents = app.world_mut().query_filtered::<Entity, With<Agent>>();
        let agent = agents.single(app.world()).unwrap();
        Self { app, agent, model }
    }

    fn goal(&self) -> &Goal {
        self.app.world().get::<Goal>(self.agent).unwrap()
    }

    fn command(&mut self, line: &str) {
        let world = self.app.world_mut();
        world.trigger(RunCommand::new(self.agent, line));
        world.flush();
    }

    #[track_caller]
    fn expect_idle(&mut self, calls: usize) {
        let start = Instant::now();
        loop {
            self.app.update();
            if self.goal().live.is_none()
                && self.app.world().get::<ActiveTurn>(self.agent).is_none()
            {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "goal did not settle after {} calls",
                self.model.request_count()
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        // An idle frame must not silently enqueue another delivery.
        for _ in 0..3 {
            self.app.update();
            assert!(self.goal().live.is_none());
            assert!(self.app.world().get::<ActiveTurn>(self.agent).is_none());
        }
        assert_eq!(self.model.request_count(), calls);
    }
}

#[test]
fn progress_continues_once_per_answer_and_evidence_finishes_the_last_turn() {
    let mut run = Session::new(&[
        "Found a failing test.",
        "GOAL_CONTINUE: patched the parser",
        "Verified.\nGOAL_COMPLETE: cargo test passed 23 tests\n",
    ]);
    run.app.world_mut().trigger(Deliver::new(
        run.agent,
        "/goal start --turns 3 fix parser",
        DeliveryMode::Steer,
    ));
    run.expect_idle(3);
    let goal = run.goal();
    assert!(goal.complete);
    assert!(goal.reason.contains("cargo test passed 23 tests"));
    assert_eq!(goal.used, 3);
    for request in run.model.requests() {
        let prompt = serde_json::to_string(request.chat_history.last().unwrap()).unwrap();
        assert!(prompt.contains("fix parser"), "{prompt}");
    }
    run.command("goal resume");
    run.expect_idle(3);
    assert!(run.goal().complete);
}

#[test]
fn budget_pause_survives_restart_and_resume_gets_a_fresh_allowance() {
    let store = MemoryStore::default();
    let mut first = Session::open(&store, &["Started.", "More work remains."]);
    first.command("goal start --turns 2 repair checkout");
    first.expect_idle(2);
    assert!(!first.goal().complete);
    assert!(!first.goal().reason.is_empty());
    drop(first);

    let mut restored = Session::open(&store, &["GOAL_COMPLETE: receipt recorded"]);
    restored.expect_idle(0);
    let goal = restored.goal();
    assert_eq!(goal.objective, "repair checkout");
    assert_eq!((goal.used, goal.limit), (2, 2));
    restored.command("goal resume --turns 1");
    restored.expect_idle(1);
    assert!(restored.goal().complete);
    assert_eq!((restored.goal().used, restored.goal().limit), (1, 1));
}

#[test]
fn pending_goal_cannot_be_duplicated_and_pause_prevents_delivery() {
    let mut run = Session::new(&["GOAL_BLOCKED: waiting for a decision"]);
    run.command("goal start first objective");
    assert!(run.goal().live.is_some());
    assert_eq!(run.goal().limit, 8);
    run.command("goal start replacement");
    run.command("goal resume");
    run.command("goal status");
    run.command("goal");
    assert_eq!(run.goal().objective, "first objective");
    run.command("goal pause");
    run.expect_idle(0);
    run.command("goal resume --turns 100");
    run.expect_idle(1);
    assert_eq!(run.goal().limit, 100);
    assert!(run.goal().reason.contains("waiting for a decision"));
    assert!(!run.goal().complete);
    run.command("goal clear");
    run.expect_idle(1);
    assert!(run.goal().objective.is_empty());
}

#[test]
fn malformed_or_missing_evidence_and_questions_pause_instead_of_looping() {
    for answer in [
        "GOAL_COMPLETE:  ",
        "GOAL_COMPLETE",
        "GOAL_COMPLETE: done",
        "GOAL_COMPLETE: concrete verification evidence covering the whole objective",
        "GOAL_COMPLETE: tests passed\nGOAL_COMPLETE: tests passed",
        "GOAL_COMPLETE: tests passed\nGOAL_COMPLETE: lint passed",
        "Which branch should I use?",
    ] {
        let mut run = Session::new(&[answer]);
        run.command("goal start update docs");
        run.expect_idle(1);
        assert!(!run.goal().complete, "{answer}");
        assert!(!run.goal().reason.is_empty(), "{answer}");
    }
}

#[test]
fn slash_text_in_objective_or_answer_is_not_another_command() {
    let mut run = Session::new(&[
        "/goal start nested goal",
        "GOAL_COMPLETE: transcript checked",
    ]);
    run.command("goal start --turns 2 /goal clear");
    run.expect_idle(2);
    assert_eq!(run.goal().objective, "/goal clear");
    assert!(run.goal().complete);
}

#[test]
fn invalid_starts_never_schedule_work() {
    let mut run = Session::new(&[]);
    for command in [
        "goal start",
        "goal start --turns 0 task",
        "goal start --turns 101 task",
        "goal start --turns one task",
        "goal start --turns 3",
        "goal resume",
    ] {
        run.command(command);
        assert!(run.goal().objective.is_empty(), "{command}");
        run.expect_idle(0);
    }
}

#[test]
fn failed_call_pauses_without_requesting_another_turn() {
    let model = Model::from_stream_turns([[MockStreamEvent::error("invalid request")]]);
    let mut run = Session::with_model(&MemoryStore::default(), model);
    run.command("goal start check migration");
    run.expect_idle(1);
    assert!(!run.goal().complete);
    assert!(!run.goal().reason.is_empty());
}

fn hold_first_request(run: &mut Session) {
    run.app.add_systems(
        AgentPass,
        (|calls: Query<Entity, (ReadyToStart, ModelCalls)>,
          mut commands: Commands,
          mut held: Local<bool>| {
            if !*held && let Some(call) = calls.iter().next() {
                commands.spawn(HoldOf(call));
                *held = true;
            }
        })
        .in_set(Stage::Gate),
    );
    run.command("goal start check migration");
    run.app.update();
    assert!(run.app.world().get::<ActiveTurn>(run.agent).is_some());
    assert!(matches!(run.goal().live, Some(Flight::Running(_))));
    assert_eq!(run.model.request_count(), 0);
}

#[test]
fn restore_mid_turn_keeps_objective_without_authorizing_work() {
    let store = MemoryStore::default();
    let mut first = Session::open(&store, &[]);
    hold_first_request(&mut first);
    drop(first);

    let mut restored = Session::open(&store, &[]);
    restored.expect_idle(0);
    assert_eq!(restored.goal().objective, "check migration");
    assert_eq!(restored.goal().used, 1);
    assert!(!restored.goal().complete);
}

#[test]
fn user_steering_preempts_follow_up_goal_turns() {
    let mut run = Session::new(&["Still investigating.", "Here is the summary."]);
    hold_first_request(&mut run);
    let world = run.app.world_mut();
    world.trigger(Deliver::new(
        run.agent,
        "Just summarize instead",
        DeliveryMode::Steer,
    ));
    let hold = world
        .query_filtered::<Entity, With<HoldOf>>()
        .single(world)
        .unwrap();
    world.despawn(hold);
    run.expect_idle(2);
    let requests = run.model.requests();
    let prompt = serde_json::to_string(requests[1].chat_history.last().unwrap()).unwrap();
    assert!(prompt.contains("Just summarize instead"), "{prompt}");
    assert_eq!(run.goal().used, 1);
    assert!(!run.goal().complete);
}

#[test]
fn user_stop_while_model_is_held_does_not_restart_the_goal() {
    let mut run = Session::new(&[]);
    hold_first_request(&mut run);
    run.app.world_mut().trigger(StopTurn::new(run.agent));
    run.expect_idle(0);
    assert!(!run.goal().complete);
    assert!(!run.goal().reason.is_empty());
}
