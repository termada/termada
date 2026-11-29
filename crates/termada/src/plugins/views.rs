//! Runs the commands behind plugin views. Each line a command prints is a
//! whole view as JSON, sent to every window. A command may keep running and
//! print on each change, or print once and exit to run again later.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use serde::Deserialize;
use termada_api::manifest::runs_here;
use termada_api::schema::PluginInvocationContext;
use termada_core::Paths;
use termada_proto::plugin::{Plugin, PluginManifestView};
use termada_proto::plugin_view::{MAX_ROWS, MAX_SPANS, MAX_TEXT, PluginView, Tone, ViewSpan};
use termada_proto::{Model, Shown, Steer};
use termada_support::process::{self, Ending};

use super::{context, run};
use crate::client::{Client, running_daemon};

/// Seconds before a command that exited runs again, unless it says.
const EVERY_SECONDS: u32 = 5;
/// The longest line read as a view.
const MAX_LINE: u64 = 256 * 1024;
const STOP_POLL: Duration = Duration::from_millis(200);

#[derive(Deserialize)]
struct RawView {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    rows: Vec<RawRow>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawRow {
    Text(String),
    Spans(Vec<RawSpan>),
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawSpan {
    Text(String),
    Styled {
        text: String,
        #[serde(default)]
        tone: Tone,
        #[serde(default)]
        bold: bool,
        #[serde(default)]
        action: Option<String>,
    },
}

/// Control characters would reach the terminal as commands.
fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(MAX_TEXT)
        .collect()
}

fn span(raw: RawSpan) -> ViewSpan {
    match raw {
        RawSpan::Text(text) => ViewSpan {
            text: clean(&text),
            ..ViewSpan::default()
        },
        RawSpan::Styled {
            text,
            tone,
            bold,
            action,
        } => ViewSpan {
            text: clean(&text),
            tone,
            bold,
            action,
        },
    }
}

/// Reads one line of a view command's output.
pub(crate) fn parse(line: &str) -> Result<PluginView, String> {
    let raw: RawView = serde_json::from_str(line).map_err(|e| e.to_string())?;
    let rows = raw
        .rows
        .into_iter()
        .take(MAX_ROWS)
        .map(|row| match row {
            RawRow::Text(text) => vec![span(RawSpan::Text(text))],
            RawRow::Spans(spans) => spans.into_iter().take(MAX_SPANS).map(span).collect(),
        })
        .collect();
    Ok(PluginView {
        title: raw.title.map(|t| clean(&t)),
        rows,
    })
}

/// A view command being kept running.
pub(crate) struct Watch {
    plugin: Plugin,
    view: PluginManifestView,
    stop: Arc<AtomicBool>,
    pid: Arc<AtomicU32>,
}

/// The name a layout gives `view` of `plugin`.
pub(crate) fn key(plugin: &str, view: &str) -> String {
    format!("{plugin}.{view}")
}

fn wanted(model: &Model) -> BTreeMap<String, (&Plugin, &PluginManifestView)> {
    model
        .plugins
        .values()
        .filter(|p| p.enabled && std::path::Path::new(&p.manifest_path).exists())
        .flat_map(|p| p.views.iter().map(move |v| (p, v)))
        .filter(|(p, v)| runs_here(&v.platforms, &p.platforms))
        .map(|(p, v)| (key(&p.plugin_id, &v.id), (p, v)))
        .collect()
}

/// Starts the views `model` has that are not running, and stops the ones
/// it no longer has.
pub(crate) fn sync(
    paths: &Paths,
    model: &Model,
    shown: &Shown,
    running: &mut BTreeMap<String, Watch>,
) {
    let wanted = wanted(model);
    let gone: Vec<String> = running
        .iter()
        .filter(|(k, w)| {
            wanted
                .get(*k)
                .is_none_or(|(p, v)| **v != w.view || p.plugin_root != w.plugin.plugin_root)
        })
        .map(|(k, _)| k.clone())
        .collect();
    for k in gone {
        if let Some(watch) = running.remove(&k) {
            watch.stop.store(true, Ordering::SeqCst);
            let pid = watch.pid.load(Ordering::SeqCst);
            if pid != 0 {
                let _ = process::end(pid, Ending::Ask);
            }
            publish(paths, &mut None, &k, None);
        }
    }
    for (k, (plugin, view)) in wanted {
        if running.contains_key(&k) {
            continue;
        }
        let mut context = context::current(model, shown, None, "plugin.view");
        context.invocation_source = Some("view".to_owned());
        let watch = Watch {
            plugin: plugin.clone(),
            view: view.clone(),
            stop: Arc::default(),
            pid: Arc::default(),
        };
        let (thread_paths, thread_plugin, thread_view, thread_key) =
            (paths.clone(), plugin.clone(), view.clone(), k.clone());
        let (stop, pid) = (watch.stop.clone(), watch.pid.clone());
        let spawned = std::thread::Builder::new()
            .name("termada-plugin-view".into())
            .spawn(move || {
                keep_running(
                    &thread_paths,
                    &thread_plugin,
                    &thread_view,
                    &context,
                    &thread_key,
                    &stop,
                    &pid,
                );
            });
        match spawned {
            Ok(_) => {
                running.insert(k, watch);
            }
            Err(e) => tracing::warn!(view = %k, error = %e, "plugin view not started"),
        }
    }
}

fn keep_running(
    paths: &Paths,
    plugin: &Plugin,
    view: &PluginManifestView,
    context: &PluginInvocationContext,
    key: &str,
    stop: &AtomicBool,
    pid: &AtomicU32,
) {
    let every = Duration::from_secs(u64::from(view.every.unwrap_or(EVERY_SECONDS).max(1)));
    let mut client = None;
    let mut last = None;
    while !stop.load(Ordering::SeqCst) {
        if let Err(e) = run_once(
            paths,
            plugin,
            view,
            context,
            key,
            pid,
            &mut client,
            &mut last,
        ) {
            tracing::warn!(view = %key, error = %e, "plugin view failed");
        }
        let mut waited = Duration::ZERO;
        while waited < every && !stop.load(Ordering::SeqCst) {
            std::thread::sleep(STOP_POLL);
            waited += STOP_POLL;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_once(
    paths: &Paths,
    plugin: &Plugin,
    view: &PluginManifestView,
    context: &PluginInvocationContext,
    key: &str,
    pid: &AtomicU32,
    client: &mut Option<Client>,
    last: &mut Option<PluginView>,
) -> Result<(), String> {
    let (program, args) = view
        .command
        .split_first()
        .ok_or("the view names no program")?;
    let env = run::variables(paths, plugin, context).map_err(|f| f.message)?;
    let mut command = std::process::Command::new(program);
    command
        .args(args)
        .current_dir(&plugin.plugin_root)
        .envs(env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = process::without_window(&mut command)
        .spawn()
        .map_err(|e| format!("cannot start {program}: {e}"))?;
    pid.store(child.id(), Ordering::SeqCst);
    termada_core::scope::plugin_started(child.id(), &plugin.plugin_id);
    let stdout = child.stdout.take().ok_or("the view has no output")?;
    let mut reader = BufReader::new(stdout);
    let read = loop {
        match next_line(&mut reader) {
            Ok(None) => break Ok(()),
            Err(e) => break Err(e.to_string()),
            Ok(Some(line)) if line.trim().is_empty() => {}
            Ok(Some(line)) => match parse(&line) {
                Ok(view) if last.as_ref() != Some(&view) => {
                    publish(paths, client, key, Some(view.clone()));
                    *last = Some(view);
                }
                Ok(_) => {}
                Err(e) => tracing::warn!(view = %key, error = %e, "plugin view not JSON"),
            },
        }
    };
    let _ = child.wait();
    termada_core::scope::plugin_ended(child.id());
    pid.store(0, Ordering::SeqCst);
    read
}

/// The next line of at most [`MAX_LINE`] bytes; a longer one is skipped.
fn next_line(reader: &mut impl BufRead) -> std::io::Result<Option<String>> {
    loop {
        let mut line = Vec::new();
        let read = reader
            .by_ref()
            .take(MAX_LINE)
            .read_until(b'\n', &mut line)?;
        if read == 0 {
            return Ok(None);
        }
        if line.ends_with(b"\n") || (read as u64) < MAX_LINE {
            return Ok(Some(String::from_utf8_lossy(&line).into_owned()));
        }
        let mut rest = Vec::new();
        while !rest.ends_with(b"\n") {
            rest.clear();
            if reader
                .by_ref()
                .take(MAX_LINE)
                .read_until(b'\n', &mut rest)?
                == 0
            {
                return Ok(None);
            }
        }
    }
}

fn publish(paths: &Paths, client: &mut Option<Client>, key: &str, view: Option<PluginView>) {
    for _ in 0..2 {
        if client.is_none() {
            *client = running_daemon(paths, "termada-plugins");
        }
        let Some(open) = client.as_mut() else {
            return;
        };
        let steer = Steer::PluginView {
            key: key.to_owned(),
            view: view.clone(),
        };
        if open.send_steer(steer).is_ok() {
            return;
        }
        *client = None;
    }
}
