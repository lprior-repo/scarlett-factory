//! The plugin driver: one thread owns every plugin runtime for the app's lifetime. As Node's event loop
//! does in the long-running server, it runs each runtime's timer queue after its load settles, so ref'd
//! intervals keep firing until the plugin clears them or the app shuts down.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rquickjs::Ctx;
use rquickjs::promise::PromiseState;

use super::plugin_modules::{PluginRuntime, describe, describe_stack, start_plugin};

type Reply = Sender<Result<String, String>>;

enum Command {
    Load { input: String, reply: Reply },
    Shutdown { done: Sender<()> },
}

struct Driver {
    commands: Sender<Command>,
    thread: JoinHandle<()>,
}

static DRIVER: Mutex<Option<Driver>> = Mutex::new(None);

/// A started plugin and the caller waiting on its load, while the load is pending.
struct Plugin {
    runtime: PluginRuntime,
    reply: Option<Reply>,
}

/// Starts `input` on the driver, blocking until its load settles. The plugin stays alive afterwards.
pub fn load(input: String) -> Result<String, String> {
    let (reply, outcome) = mpsc::channel();
    let commands = {
        let mut driver = lock_driver();
        if driver.is_none() {
            *driver = Some(spawn_driver()?);
        }
        match driver.as_ref() {
            Some(running) => running.commands.clone(),
            None => return Err("plugin driver is unavailable".to_owned()),
        }
    };
    commands
        .send(Command::Load { input, reply })
        .map_err(|_| "plugin driver has shut down".to_owned())?;
    outcome
        .recv()
        .map_err(|_| "plugin driver has shut down".to_owned())?
}

/// Stops the driver: pending loads fail, and every plugin runtime is torn down. Call once the app shuts
/// down. A later `load` starts a new driver.
pub fn shutdown() {
    let running = lock_driver().take();
    if let Some(Driver { commands, thread }) = running {
        let (done, acknowledged) = mpsc::channel();
        if commands.send(Command::Shutdown { done }).is_ok() {
            let _ = acknowledged.recv();
        }
        let _ = thread.join();
    }
}

fn lock_driver() -> MutexGuard<'static, Option<Driver>> {
    DRIVER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn spawn_driver() -> Result<Driver, String> {
    let (commands, received) = mpsc::channel();
    let thread = std::thread::Builder::new()
        .name("plugin-driver".to_owned())
        .spawn(move || run(received))
        .map_err(|err| format!("starting the plugin driver: {err}"))?;
    Ok(Driver { commands, thread })
}

fn run(commands: Receiver<Command>) {
    let mut plugins: Vec<Plugin> = Vec::new();
    loop {
        let due = pump_all(&mut plugins);
        let command = match due {
            Some(at) => match commands.recv_timeout(at.saturating_duration_since(Instant::now())) {
                Ok(command) => Some(command),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            },
            None => match commands.recv() {
                Ok(command) => Some(command),
                Err(_) => return,
            },
        };
        match command {
            Some(Command::Load { input, reply }) => match start_plugin(&input) {
                Ok(runtime) => plugins.push(Plugin {
                    runtime,
                    reply: Some(reply),
                }),
                Err(err) => {
                    let _ = reply.send(Err(err));
                }
            },
            Some(Command::Shutdown { done }) => {
                shutdown_all(plugins);
                let _ = done.send(());
                return;
            }
            None => {}
        }
    }
}

/// Pumps every plugin and returns the earliest time a ref'd timer is due. A plugin whose timer throws
/// is dropped, since Node would exit the process on that uncaught exception.
fn pump_all(plugins: &mut Vec<Plugin>) -> Option<Instant> {
    let mut earliest: Option<Instant> = None;
    plugins.retain_mut(|plugin| match pump(plugin) {
        Ok(due) => {
            earliest = match (earliest, due) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (None, due) => due,
                (earliest, None) => earliest,
            };
            true
        }
        Err(err) => {
            if let Some(reply) = plugin.reply.take() {
                let _ = reply.send(Err(err.clone()));
            }
            eprintln!("plugin timer failed: {err}");
            false
        }
    });
    earliest
}

/// Runs the plugin's ready jobs and timers until nothing is ready, replying to its load once settled.
/// Returns when its next ref'd timer is due, or `None` when it has none.
fn pump(plugin: &mut Plugin) -> Result<Option<Instant>, String> {
    let Plugin { runtime, reply } = plugin;
    let PluginRuntime {
        run_tick,
        close,
        load,
        context,
        ..
    } = runtime;
    context.with(|ctx| {
        loop {
            run_close(&ctx, close)?;
            settle(&ctx, load, reply, false)?;
            let tick = run_tick
                .clone()
                .restore(&ctx)
                .map_err(|err| describe_stack(&ctx, err))?;
            let wait: f64 = tick.call(()).map_err(|err| describe_stack(&ctx, err))?;
            if wait < 0.0 {
                run_close(&ctx, close)?;
                settle(&ctx, load, reply, true)?;
                return Ok(None);
            }
            if wait > 0.0 {
                return Ok(Some(
                    Instant::now() + Duration::from_secs_f64(wait / 1000.0),
                ));
            }
        }
    })
}

/// Sends the load's outcome once its promise has settled, or unconditionally when `force` is set,
/// as Node's loop does when nothing ref'd is left to run.
fn settle(
    ctx: &Ctx<'_>,
    load: &rquickjs::Persistent<rquickjs::Promise<'static>>,
    reply: &mut Option<Reply>,
    force: bool,
) -> Result<(), String> {
    if reply.is_none() {
        return Ok(());
    }
    let promise = load
        .clone()
        .restore(ctx)
        .map_err(|err| describe(ctx, err))?;
    if !force && promise.state() == PromiseState::Pending {
        return Ok(());
    }
    let outcome = promise.finish::<String>().map_err(|err| describe(ctx, err));
    if let Some(waiting) = reply.take() {
        let _ = waiting.send(outcome);
    }
    Ok(())
}

/// Runs the callback scope's close: the tick queue, then the microtasks it queued, as Node does after a callback.
fn run_close(
    ctx: &Ctx<'_>,
    close: &rquickjs::Persistent<rquickjs::Function<'static>>,
) -> Result<(), String> {
    let close = close
        .clone()
        .restore(ctx)
        .map_err(|err| describe(ctx, err))?;
    close
        .call::<_, ()>(())
        .map_err(|err| describe_stack(ctx, err))
}

/// Drops every plugin: pending loads are cancelled, and each runtime's queued jobs run before its
/// context and runtime are freed.
fn shutdown_all(plugins: Vec<Plugin>) {
    for mut plugin in plugins {
        if let Some(waiting) = plugin.reply.take() {
            let _ = waiting.send(Err(
                "plugin runtime shut down before its load settled".to_owned()
            ));
        }
        let _ = plugin
            .runtime
            .context
            .with(|ctx| run_close(&ctx, &plugin.runtime.close));
    }
}
