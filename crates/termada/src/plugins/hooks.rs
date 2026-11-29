//! The plugin runtime's own thread: once the daemon answers, it reads
//! every manifest again, runs the startup hooks, then runs event hooks on
//! each API event until the daemon ends.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use termada_api::manifest::runs_here;
use termada_api::schema::{EventEnvelope, PLUGIN_HOOK_EVENT_KINDS};
use termada_core::Paths;
use termada_proto::plugin::Plugin;
use termada_proto::{Model, Shown};

use super::context;
use super::run::{self, Cause};
use crate::api::events::{self, Look, Seen};
use crate::client::running_daemon;

/// How long the runtime waits for the daemon it runs in to answer.
const DAEMON_WAIT: Duration = Duration::from_secs(30);

/// Starts the runtime on a thread of its own.
pub(crate) fn start(paths: Paths) {
    let spawned = std::thread::Builder::new()
        .name("termada-plugins".into())
        .spawn(move || run(&paths));
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "plugins cannot run: no thread for them");
    }
}

fn run(paths: &Paths) {
    let (tx, rx) = mpsc::channel();
    let waited = Instant::now();
    let (mut model, mut polled) = loop {
        match events::watch(paths, tx.clone()) {
            Ok(first) => break first,
            Err(fail) if waited.elapsed() >= DAEMON_WAIT => {
                tracing::warn!(error = %fail.message, "plugins cannot run: the daemon is not answering");
                return;
            }
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    };
    drop(tx);
    if let Some(mut client) = running_daemon(paths, "termada-plugins") {
        model = super::refresh(&mut client, model);
        super::installs::sweep(paths, &mut client);
    }
    startup(paths, &model, &polled.shown);
    let mut views = std::collections::BTreeMap::new();
    super::views::sync(paths, &model, &polled.shown, &mut views);
    let mut seen = Look::of(&model, &polled);
    for msg in rx {
        match msg {
            Seen::Model(m) => {
                model = *m;
                super::views::sync(paths, &model, &polled.shown, &mut views);
            }
            Seen::Polled(p) if p == polled => continue,
            Seen::Polled(p) => polled = p,
        }
        let now = Look::of(&model, &polled);
        for event in events::changes(&seen, &now, &model) {
            on_event(paths, &mut model, &polled.shown, &event);
        }
        seen = now;
    }
}

/// Runs every enabled plugin's startup hooks, in id order.
fn startup(paths: &Paths, model: &Model, shown: &Shown) {
    let mut context = context::current(model, shown, None, "plugin.startup");
    context.invocation_source = Some("startup".to_owned());
    for plugin in model.plugins.values().filter(|p| runnable(p)) {
        for hook in &plugin.startup {
            if runs_here(&hook.platforms, &plugin.platforms) {
                started(run::start(
                    paths,
                    plugin,
                    Cause::Event("startup".to_owned(), None),
                    hook.command.clone(),
                    &context,
                ));
            }
        }
    }
}

/// Runs the hooks every enabled plugin has for `event`, after reading the
/// manifests again so an edit takes effect without linking again.
fn on_event(paths: &Paths, model: &mut Model, shown: &Shown, event: &EventEnvelope) {
    if !PLUGIN_HOOK_EVENT_KINDS.contains(&event.event) {
        return;
    }
    if let Some(mut client) = running_daemon(paths, "termada-plugins") {
        *model = super::refresh(&mut client, std::mem::take(model));
    }
    let name = event.event.dot_name();
    super::drop_ins::run(name, event);
    crate::agent::leads::tell(paths, model, event);
    let hooked: Vec<&Plugin> = model
        .plugins
        .values()
        .filter(|p| runnable(p) && p.events.iter().any(|h| h.on == name))
        .collect();
    if hooked.is_empty() {
        return;
    }
    let json = serde_json::to_string(event)
        .inspect_err(|e| tracing::warn!(error = %e, "event not written for plugins"))
        .ok();
    let context = context::of_event(model, shown, event, name);
    for plugin in hooked {
        for hook in plugin.events.iter().filter(|h| h.on == name) {
            if runs_here(&hook.platforms, &plugin.platforms) {
                started(run::start(
                    paths,
                    plugin,
                    Cause::Event(name.to_owned(), json.clone()),
                    hook.command.clone(),
                    &context,
                ));
            }
        }
    }
}

/// Whether `plugin` is on and its manifest is still there.
fn runnable(plugin: &Plugin) -> bool {
    plugin.enabled && std::path::Path::new(&plugin.manifest_path).exists()
}

fn started(result: Result<termada_api::schema::PluginCommandLogInfo, crate::api::Fail>) {
    if let Err(fail) = result {
        tracing::warn!(code = fail.code, error = %fail.message, "plugin hook not run");
    }
}
