//! Acts on a whole group of chats, on every machine it reaches. Each chat
//! carries its own group, so a change to a group is one command for each of
//! its chats, on that chat's machine.

use termada_proto::{Group, GroupId, Session};

use super::workers::paired;
use super::*;

/// `manage_group`'s arguments.
#[derive(Debug, Deserialize)]
pub(super) struct GroupArgs {
    action: String,
    #[serde(default)]
    group: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    minutes: Option<u32>,
}

/// One machine a group may have chats on: its name, `None` for this one.
struct Place {
    machine: Option<String>,
    client: Client,
    model: Model,
}

impl Place {
    /// The chats of group `id` here, the most recently active first.
    fn chats(&self, id: GroupId) -> Vec<&Session> {
        let mut chats: Vec<&Session> = self
            .model
            .sessions
            .values()
            .filter(|s| s.agent.is_some() && s.group.as_ref().is_some_and(|g| g.id == id))
            .collect();
        chats.sort_by_key(|s| std::cmp::Reverse(s.last_change_ms));
        chats
    }

    /// What to call a chat: its title, its pane, which the tools take, and
    /// its machine when that is another one.
    fn called(&self, s: &Session, mine: Option<PaneId>) -> String {
        let title = self.model.row_title(s, None);
        match &self.machine {
            Some(machine) => format!("{title} ({}) on {machine}", s.pane),
            None if Some(s.pane) == mine => format!("{title} ({}), you", s.pane),
            None => format!("{title} ({})", s.pane),
        }
    }
}

/// Runs `manage_group` for the agent in pane `mine`.
pub(super) fn manage(
    paths: &Paths,
    client: Client,
    model: Model,
    mine: Option<PaneId>,
    args: &GroupArgs,
) -> anyhow::Result<String> {
    let own = own_group(&model, mine);
    let (mut places, unreached) = everywhere(paths, client, model);
    let group = match args.group.as_deref().map(str::trim) {
        Some(name) if !name.is_empty() => {
            named(&places, own, name).ok_or_else(|| no_group(&places, name))?
        }
        _ => own.ok_or_else(|| anyhow!("you are in no group; give group, a group's name"))?,
    };
    let mut text = if args.action == "list" {
        list(&places, &group, mine)
    } else {
        change(&mut places, &group, mine, args)?
    };
    if !unreached.is_empty() {
        text.push_str(&format!(
            "\nNot answering, so its chats there are left out: {}.",
            unreached.join("; ")
        ));
    }
    Ok(text)
}

/// The group called `name` in any case: the caller's own first, then one in
/// `model`, then one on another machine, else a new one.
pub(super) fn find_or_new(
    paths: &Paths,
    sock: &std::path::Path,
    here: Option<PaneId>,
    model: &Model,
    name: &str,
) -> anyhow::Result<Group> {
    if name.trim().is_empty() {
        return Err(anyhow!("group is the group's name"));
    }
    let mut client = connect(sock)?;
    let home = client.model()?;
    let own = own_group(&home, here).filter(|g| g.is_called(name));
    Ok(own
        .or_else(|| Group::named(model, name))
        .or_else(|| named(&everywhere(paths, client, home).0, None, name))
        .unwrap_or_else(|| Group::new(name)))
}

fn own_group(model: &Model, mine: Option<PaneId>) -> Option<Group> {
    model.session_in(mine?)?.group.clone()
}

/// This machine and each paired one that answers, and why each other did not.
fn everywhere(paths: &Paths, client: Client, model: Model) -> (Vec<Place>, Vec<String>) {
    let (reached, unreached) = paired(paths);
    let here = Place {
        machine: None,
        client,
        model,
    };
    let far = reached.into_iter().map(|f| Place {
        machine: Some(f.machine),
        client: f.client,
        model: f.model,
    });
    (std::iter::once(here).chain(far).collect(), unreached)
}

fn named(places: &[Place], own: Option<Group>, name: &str) -> Option<Group> {
    own.filter(|g| g.is_called(name))
        .or_else(|| places.iter().find_map(|p| Group::named(&p.model, name)))
}

fn no_group(places: &[Place], name: &str) -> anyhow::Error {
    let known: std::collections::BTreeSet<&str> = places
        .iter()
        .flat_map(|p| p.model.sessions.values())
        .filter_map(|s| Some(s.group.as_ref()?.name.as_str()))
        .collect();
    if known.is_empty() {
        return anyhow!("no group {name}; there are no groups");
    }
    let known: Vec<&str> = known.into_iter().collect();
    anyhow!("no group {name}; the groups are {}", known.join(", "))
}

fn list(places: &[Place], group: &Group, mine: Option<PaneId>) -> String {
    let now = now_ms();
    let mut out = vec![format!("Group {}:", group.name)];
    for place in places {
        for s in place.chats(group.id) {
            out.push(format!(
                "  {}  {}  {}{}  {}",
                place.called(s, mine),
                s.agent.as_deref().unwrap_or_default(),
                agent::status(s).word(),
                if s.settled { ", settled" } else { "" },
                ago(now, s.last_change_ms),
            ));
            if let Some(last) = &s.last_summary {
                out.push(format!("    last said: {}", reading::one_line(last)));
            }
        }
    }
    out.join("\n")
}

/// Makes the change `args` ask for to each chat of `group`, going on past
/// one that refuses, and says which were left as they were.
fn change(
    places: &mut [Place],
    group: &Group,
    mine: Option<PaneId>,
    args: &GroupArgs,
) -> anyhow::Result<String> {
    let action = args.action.as_str();
    let renamed = args.name.as_deref().map(str::trim).unwrap_or_default();
    if action == "rename" && renamed.is_empty() {
        return Err(anyhow!("give name, the group's new name"));
    }
    let command = |session| match action {
        "rename" => Some(Command::SessionGroup {
            session,
            group: Some(Group {
                id: group.id,
                name: renamed.to_owned(),
            }),
        }),
        "ungroup" => Some(Command::SessionGroup {
            session,
            group: None,
        }),
        _ => manage::ranking(action, session, args.minutes),
    };
    let mut done = 0;
    let mut left = Vec::new();
    for place in places {
        let chats: Vec<Session> = place.chats(group.id).into_iter().cloned().collect();
        for s in chats {
            let command = command(s.id).ok_or_else(|| {
                anyhow!(
                    "no action {action}; list, rename, ungroup, settle, unsettle, snooze, wake, \
                     pin or unpin"
                )
            })?;
            let result = match unfinished(&s).filter(|_| action == "settle") {
                Some(why) => Err(anyhow!(why)),
                None => place.client.command(command),
            };
            match result {
                Ok(_) => done += 1,
                Err(e) => left.push(format!("  {}: {e:#}", place.called(&s, mine))),
            }
        }
    }
    let chats = if done == 1 { "chat" } else { "chats" };
    let mut out = format!("{}: {action} done for {done} {chats}.", group.name);
    if !left.is_empty() {
        out.push_str(&format!("\nLeft as they were:\n{}", left.join("\n")));
    }
    Ok(out)
}

/// Why a chat is not finished with, so settling its group leaves it.
fn unfinished(s: &Session) -> Option<&'static str> {
    match agent::status(s) {
        agent::Status::Blocked => Some("needs the user"),
        agent::Status::Failed => Some("failed"),
        agent::Status::Working => Some("working"),
        _ => s.awaits_background().then_some("working in the background"),
    }
}
