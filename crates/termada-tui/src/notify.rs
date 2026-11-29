//! Notifications: which client shows them, and how they sound; what they
//! say is [`termada_proto::notice`].

use std::path::PathBuf;

use termada_config::{AgentSound, SoundConfig, ToastConfig, ToastDelivery};
use termada_proto::Model;
pub use termada_proto::notice::{Notice, NoticeKind, exit_words, notices, still_so};

use crate::sound::Chime;

/// What a notification sounds like.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sound {
    /// The host terminal's bell.
    Bell,
    /// One of Termada's chimes.
    Chime(Chime),
    /// A sound file played on this machine.
    File(PathBuf),
}

/// The sound for `notices` shown together, if any sounds under
/// `[ui.sound]`: the first that needs you, else the first, by its kind's
/// file, else `path`, else its chime, else the bell.
pub fn sound(notices: &[Notice], model: &Model, config: &SoundConfig) -> Option<Sound> {
    let sounds = |n: &&Notice| {
        let agent = model.session_in(n.pane).and_then(|s| s.agent.as_deref());
        match agent.and_then(|a| config.agents.get(a)) {
            Some(AgentSound::On) => true,
            Some(AgentSound::Off) => false,
            Some(AgentSound::Default) | None => config.enabled,
        }
    };
    let heard: Vec<&Notice> = notices.iter().filter(sounds).collect();
    let first = heard
        .iter()
        .find(|n| n.kind == NoticeKind::NeedsYou)
        .or(heard.first())?;
    let (file, chime) = match first.kind {
        NoticeKind::NeedsYou => (config.request_path.as_ref(), Chime::NeedsYou),
        NoticeKind::Finished => (config.done_path.as_ref(), Chime::Done),
        NoticeKind::Exited => (None, Chime::NeedsYou),
    };
    Some(plain(file.or(config.path.as_ref()), chime, config))
}

/// The sound for a notification no agent made, as from `termada notify`.
pub fn script_sound(config: &SoundConfig) -> Option<Sound> {
    config
        .enabled
        .then(|| plain(config.path.as_ref(), Chime::Done, config))
}

fn plain(file: Option<&PathBuf>, chime: Chime, config: &SoundConfig) -> Sound {
    match file {
        Some(f) => Sound::File(f.clone()),
        None if config.chimes => Sound::Chime(chime),
        None => Sound::Bell,
    }
}

/// True when `notice` may be shown under the `[ui.toast]` settings.
/// `minute_of_day` is the local time, when known.
pub fn allowed(
    notice: &Notice,
    model: &Model,
    toast: &ToastConfig,
    minute_of_day: Option<u16>,
) -> bool {
    toast.delivery != ToastDelivery::Off && toast.lets_through(notice, model, minute_of_day)
}

/// True when this client is the one that notifies: the active-client file
/// names it, or names nobody alive (missing, unreadable, or a dead pid),
/// so it takes over.
pub fn should_notify(own_pid: u32, file: Option<u32>, alive: impl Fn(u32) -> bool) -> bool {
    match file {
        Some(pid) if pid == own_pid => true,
        Some(pid) => !alive(pid),
        None => true,
    }
}

/// The name of process `pid` (the last part of its program's path), or
/// `None` when no such process runs. `ps` sees every user's processes.
#[cfg(unix)]
pub fn process_name(pid: u32) -> Option<String> {
    let out = std::process::Command::new("ps")
        .args(["-o", "comm=", "-p", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let comm = text.trim();
    (out.status.success() && !comm.is_empty())
        .then(|| comm.rsplit('/').next().unwrap_or(comm).to_owned())
}

/// The name of process `pid`, or `None` when no such process runs.
#[cfg(windows)]
pub fn process_name(pid: u32) -> Option<String> {
    termada_agents::leader_name(pid)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::path::PathBuf;

    use termada_proto::{
        AgentState, Event, ExitReason, Layout, Pane, PaneStatus, Pending, PendingKind, Session,
        SessionId, Tab, TabId, Workspace, WorkspaceId,
    };

    use termada_config::QuietHours;
    use termada_proto::PaneId;

    use super::*;

    /// A model with one agent pane in workspace `ws`.
    fn one_agent(ws: &str) -> (Model, PaneId, SessionId) {
        let mut m = Model::default();
        let (w, t, p, s) = (
            WorkspaceId::new(),
            TabId::new(),
            PaneId::new(),
            SessionId::new(),
        );
        m.apply(&Event::WorkspaceCreated {
            workspace: Workspace {
                id: w,
                label: ws.into(),
                cwd: PathBuf::from("/"),
                tabs: vec![],
                tokens: Default::default(),
            },
        });
        m.apply(&Event::TabCreated {
            tab: Tab {
                id: t,
                workspace: w,
                label: None,
                layout: Layout::Pane(p),
            },
        });
        let mut session = Session::new(s, p, 0);
        session.agent = Some("claude".into());
        session.title = Some("Fix the parser".into());
        m.panes.insert(
            p,
            Pane {
                id: p,
                tab: t,
                label: None,
                cwd: PathBuf::from("/"),
                argv: vec![],
                status: PaneStatus::Running { child_pid: 1 },
                session: s,
                temporary: false,
                pinned_size: None,
                right_click_to_program: false,
                scopes: Vec::new(),
                lead: None,
                watches_pr: false,
            },
        );
        m.sessions.insert(s, session);
        (m, p, s)
    }

    fn blocked(m: &Model, s: SessionId) -> Model {
        let mut m = m.clone();
        let session = m.sessions.get_mut(&s).unwrap();
        session.activity = AgentState::Blocked;
        session.pending = Some(Pending {
            kind: PendingKind::Permission,
            message: Some("Bash".into()),
            since_ms: 0,
        });
        m
    }

    #[test]
    fn needs_you_notifies_once() {
        let (before, pane, s) = one_agent("api");
        let after = blocked(&before, s);
        let got = notices(&before, &after, None, true);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].pane, pane);
        assert_eq!(got[0].kind, NoticeKind::NeedsYou);
        assert_eq!(got[0].title, "claude needs you");
        assert_eq!(got[0].body, "api: Bash");
        // Still waiting is not news.
        assert!(notices(&after, &after.clone(), None, true).is_empty());
    }

    #[test]
    fn shown_and_focused_pane_does_not_notify() {
        let (before, pane, s) = one_agent("api");
        let after = blocked(&before, s);
        assert!(notices(&before, &after, Some(pane), true).is_empty());
        // Shown, but the host terminal is in the background.
        assert_eq!(notices(&before, &after, Some(pane), false).len(), 1);
        // A turn that finishes elsewhere still notifies.
        let mut done = before.clone();
        done.sessions.get_mut(&s).unwrap().finished_unseen = true;
        let got = notices(&before, &done, Some(PaneId::new()), true);
        assert_eq!(got[0].kind, NoticeKind::Finished);
        assert_eq!(got[0].title, "claude finished");
        assert_eq!(got[0].body, "api: Fix the parser");
    }

    #[test]
    fn quiet_hours_cross_midnight() {
        let night = QuietHours {
            start_min: 22 * 60,
            end_min: 7 * 60,
        };
        assert!(night.holds(23 * 60));
        assert!(night.holds(0));
        assert!(night.holds(6 * 60 + 59));
        assert!(!night.holds(7 * 60));
        assert!(!night.holds(12 * 60));
        let lunch = QuietHours {
            start_min: 12 * 60,
            end_min: 13 * 60,
        };
        assert!(lunch.holds(12 * 60 + 30));
        assert!(!lunch.holds(13 * 60));
        let (before, _, s) = one_agent("api");
        let notice = &notices(&before, &blocked(&before, s), None, true)[0];
        let toast = ToastConfig {
            quiet_hours: Some(night),
            ..ToastConfig::default()
        };
        assert!(!allowed(notice, &before, &toast, Some(23 * 60)));
        assert!(allowed(notice, &before, &toast, Some(12 * 60)));
        // An unknown local time never silences.
        assert!(allowed(notice, &before, &toast, None));
    }

    #[test]
    fn muted_workspace_is_silent() {
        let (before, _, s) = one_agent("api");
        let notice = &notices(&before, &blocked(&before, s), None, true)[0];
        let muted = ToastConfig {
            muted_workspaces: vec!["api".into()],
            ..ToastConfig::default()
        };
        assert!(!allowed(notice, &before, &muted, None));
        let other = ToastConfig {
            muted_workspaces: vec!["web".into()],
            ..ToastConfig::default()
        };
        assert!(allowed(notice, &before, &other, None));
        let off = ToastConfig {
            delivery: ToastDelivery::Off,
            ..ToastConfig::default()
        };
        assert!(!allowed(notice, &before, &off, None));
    }

    #[test]
    fn unexpected_exit_notifies() {
        let (before, pane, _) = one_agent("api");
        let exited = |code, reason| {
            let mut m = before.clone();
            m.panes.get_mut(&pane).unwrap().status = PaneStatus::Exited { code, reason };
            m
        };
        let got = notices(
            &before,
            &exited(Some(1), ExitReason::ProcessEnded),
            None,
            true,
        );
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].kind, NoticeKind::Exited);
        assert_eq!(got[0].title, "claude exited with code 1");
        let got = notices(&before, &exited(None, ExitReason::KeeperGone), None, true);
        assert_eq!(got[0].title, "claude lost its terminal");
        // A clean exit is expected.
        let clean = exited(Some(0), ExitReason::ProcessEnded);
        assert!(notices(&before, &clean, None, true).is_empty());
        // So is a plain shell ending.
        let mut shell = before.clone();
        for session in shell.sessions.values_mut() {
            session.agent = None;
        }
        let mut shell_exit = shell.clone();
        shell_exit.panes.get_mut(&pane).unwrap().status = PaneStatus::Exited {
            code: Some(1),
            reason: ExitReason::ProcessEnded,
        };
        assert!(notices(&shell, &shell_exit, None, true).is_empty());
    }

    #[test]
    fn only_the_last_active_client_notifies() {
        let alive = |pid| pid == 10 || pid == 20;
        // The file names this client.
        assert!(should_notify(10, Some(10), alive));
        // It names another live client.
        assert!(!should_notify(10, Some(20), alive));
        // It names a dead one, or nobody: take over.
        assert!(should_notify(10, Some(30), alive));
        assert!(should_notify(10, None, alive));
    }

    #[cfg(unix)]
    #[test]
    fn process_names() {
        // Another user's process is seen, not taken for dead.
        assert!(process_name(1).is_some());
        let mut child = std::process::Command::new("sleep")
            .arg("5")
            .spawn()
            .unwrap();
        let pid = child.id();
        assert_eq!(process_name(pid).as_deref(), Some("sleep"));
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(process_name(pid), None);
    }
}
