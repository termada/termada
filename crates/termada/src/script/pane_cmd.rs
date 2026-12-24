//! Runs the pane subcommands.

use super::*;

/// Runs a `pane` command other than the reports.
pub fn pane(cmd: PaneCmd) -> anyhow::Result<()> {
    if let PaneCmd::Report(report) = cmd {
        crate::report::run(report);
        return Ok(());
    }
    let paths = Paths::resolve()?;
    let mut client = Client::connect(&paths)?;
    match cmd {
        PaneCmd::List { json } => {
            let rows = pane_rows(&client.model()?);
            if json {
                return print_json(&rows);
            }
            for p in rows {
                // An agent shows what it is doing; anything else, whether
                // it runs.
                let what = match &p.agent {
                    Some(agent) if matches!(p.status, "asleep" | "waiting to resume") => {
                        format!("{agent} {}", p.status)
                    }
                    Some(agent) => {
                        let guess = if p.best_guess { "~" } else { "" };
                        format!("{agent} {guess}{}", p.activity)
                    }
                    None => p.status.to_owned(),
                };
                let mark = if p.needs_you { "  needs you" } else { "" };
                println!(
                    "{}  {}  {what}{mark}  {}",
                    p.id,
                    p.label.as_deref().unwrap_or("-"),
                    p.cwd.display()
                );
            }
        }
        PaneCmd::Read { pane, lines, json } => read(&mut client, pane_id(&pane)?, lines, json)?,
        PaneCmd::Search {
            text,
            workspace,
            json,
        } => {
            let workspace = workspace.as_deref().map(workspace_id).transpose()?;
            let reply = client.query(Query::SearchText {
                query: text,
                workspace,
            })?;
            let QueryReply::Found { matches, more } = reply else {
                return Err(anyhow!("the daemon answered a search with something else"));
            };
            if json {
                return print_json(&serde_json::json!({ "matches": matches, "more": more }));
            }
            for m in &matches {
                println!("{}  {}  {}", m.pane, m.row, m.line);
            }
            if more {
                println!("… more lines matched; narrow the search or add --workspace");
            }
        }
        PaneCmd::SendText {
            pane,
            text,
            expect_session,
            now,
        } => {
            client.command(Command::PaneSendText {
                pane: pane_id(&pane)?,
                text,
                expect_session: session_id(expect_session.as_deref())?,
                now,
            })?;
        }
        PaneCmd::SendKeys {
            pane,
            keys,
            expect_session,
        } => send_keys(
            &mut client,
            pane_id(&pane)?,
            &keys,
            session_id(expect_session.as_deref())?,
        )?,
        PaneCmd::Focus { pane } => client.steer(Steer::FocusPane(pane_id(&pane)?))?,
        PaneCmd::Zoom { pane } => client.steer(Steer::ZoomPane(pane_id(&pane)?))?,
        PaneCmd::Run {
            pane,
            wait,
            timeout,
            json,
            expect_session,
            command,
        } => {
            let pane = pane_id(&pane)?;
            let expect_session = session_id(expect_session.as_deref())?;
            let joined = command.join(" ");
            if !wait {
                // One text with its Enter, so the Enter cannot overtake text
                // still waiting for the user to pause.
                client.command(Command::PaneSendText {
                    pane,
                    text: entered(&joined),
                    expect_session,
                    now: false,
                })?;
            } else {
                let token = termada_proto::CommandId::new().to_string();
                let wrapped = format!(
                    "printf '__TMD_B_%s__\\n' '{token}'; {joined}; printf '\\n__TMD_E_%s:%d__\\n' '{token}' $?"
                );
                client.command(Command::PaneSendText {
                    pane,
                    text: entered(&wrapped),
                    expect_session,
                    now: false,
                })?;
                let end_re = Regex::new(&format!(
                    r"^__TMD_E_{}:(-?[0-9]+)__$",
                    regex::escape(&token)
                ))?;
                let (_, matched) = wait_output(&mut client, pane, &end_re, Some(2000), timeout)?;
                let exit_code: i32 = end_re
                    .captures(&matched)
                    .and_then(|c| c.get(1))
                    .and_then(|m| m.as_str().parse().ok())
                    .unwrap_or(1);
                let text = pane_text(&mut client, pane, Some(2000))?;
                let output = extract_run_output(&text, &token, &end_re);
                if json {
                    print_json(&serde_json::json!({
                        "pane": pane.to_string(),
                        "exit_code": exit_code,
                        "output": output,
                    }))?;
                } else if !output.is_empty() {
                    println!("{output}");
                }
                if exit_code != 0 {
                    std::process::exit(exit_code);
                }
            }
        }
        PaneCmd::WaitOutput {
            pane,
            text,
            regex,
            lines,
            timeout,
            json,
        } => {
            let pane = pane_id(&pane)?;
            let pattern = match (text, regex) {
                (_, Some(re)) => Regex::new(&re).with_context(|| format!("--regex {re:?}"))?,
                (Some(text), None) => Regex::new(&regex::escape(&text))?,
                (None, None) => return Err(anyhow!("give --match or --regex")),
            };
            let (line, found) = wait_output(&mut client, pane, &pattern, lines, timeout)?;
            if json {
                return print_json(&serde_json::json!({
                    "pane": pane.to_string(),
                    "line": line,
                    "text": found,
                }));
            }
            println!("{found}");
        }
        PaneCmd::Split {
            pane,
            direction,
            cwd,
            argv,
        } => {
            let cwd = client.pane_folder(cwd)?;
            let reply = client.command(Command::PaneSplit {
                pane: pane_id(&pane)?,
                direction: match direction {
                    SplitWay::SideBySide => SplitDirection::SideBySide,
                    SplitWay::Stacked => SplitDirection::Stacked,
                },
                cwd,
                argv,
                temporary: false,
            })?;
            if let ReplyBody::Pane { pane } = reply {
                println!("{pane}");
            }
        }
        PaneCmd::Close { pane } => {
            client.command(Command::PaneClose {
                pane: pane_id(&pane)?,
            })?;
        }
        PaneCmd::Swap { a, b } => {
            client.command(Command::PaneSwap {
                a: pane_id(&a)?,
                b: pane_id(&b)?,
            })?;
        }
        PaneCmd::Resize { pane, toward, step } => {
            client.command(Command::PaneResize {
                pane: pane_id(&pane)?,
                toward: match toward {
                    Toward::Left => Direction::Left,
                    Toward::Right => Direction::Right,
                    Toward::Up => Direction::Up,
                    Toward::Down => Direction::Down,
                },
                step_permille: step,
            })?;
        }
        PaneCmd::Rename { pane, label } => rename(&mut client, pane_id(&pane)?, Some(label))?,
        PaneCmd::Move { pane, to } => {
            client.command(Command::PaneMove {
                pane: pane_id(&pane)?,
                to: move_target(&to)?,
            })?;
        }
        PaneCmd::Fork { pane } => {
            open_beside(&mut client, &pane, |session| Command::SessionFork {
                session,
            })?;
        }
        PaneCmd::Fresh { pane } => {
            open_beside(&mut client, &pane, |session| Command::SessionStartFresh {
                session,
            })?;
        }
        PaneCmd::Restart { panes, idle } => {
            let panes = if idle {
                idle_agents(&client.model()?)
            } else {
                pane_ids(&panes)?
            };
            for_each(&mut client, panes, "restarted", |pane| {
                Command::PaneRestart { pane }
            })?;
        }
        PaneCmd::Sleep { panes } => {
            if client.server_minor() < termada_proto::SLEEP_MINOR {
                anyhow::bail!("this Termada daemon is too old to put a chat to sleep; update it");
            }
            for_each(&mut client, pane_ids(&panes)?, "asleep", |pane| {
                Command::PaneSleep { pane }
            })?;
        }
        PaneCmd::Save { panes, all } => {
            let panes = if all {
                client.model()?.not_saving()
            } else {
                pane_ids(&panes)?
            };
            println!("Each agent is saved once it is idle.");
            for_each(&mut client, panes, "saved", |pane| Command::SessionSave {
                pane,
            })?;
        }
        PaneCmd::Pin { pane, off } => {
            let session = session_of(&client.model()?, pane_id(&pane)?)?;
            client.command(Command::SessionPin {
                session,
                pinned: !off,
            })?;
        }
        PaneCmd::Group { pane, name, .. } => {
            crate::agent::leads::can_group(&client)?;
            let model = client.model()?;
            let session = session_of(&model, pane_id(&pane)?)?;
            client.command(Command::SessionGroup {
                session,
                group: name.map(|name| {
                    termada_proto::Group::named(&model, &name)
                        .unwrap_or_else(|| termada_proto::Group::new(&name))
                }),
            })?;
        }
        PaneCmd::Settle { pane, off } => {
            let session = session_of(&client.model()?, pane_id(&pane)?)?;
            client.command(Command::SessionSettle {
                session,
                settled: !off,
            })?;
        }
        PaneCmd::Snooze { pane, duration } => {
            let session = session_of(&client.model()?, pane_id(&pane)?)?;
            client.command(Command::SessionSnooze {
                session,
                until_ms: snooze_until(&duration, now_ms())?,
            })?;
        }
        PaneCmd::ReportPr {
            pane,
            url,
            title,
            json,
        } => {
            let pane = pane_id(&pane)?;
            let mut pr = termada_proto::TrackedPr::from_url(&url, now_ms()).ok_or_else(|| {
                anyhow!(
                    "not a GitHub pull request URL: {url} (expected https://github.com/owner/repo/pull/123)"
                )
            })?;
            if let Some(title) = title.filter(|t| !t.trim().is_empty()) {
                pr.title = Some(title);
            }
            client.command(Command::SessionReportPr {
                pane,
                pr: pr.clone(),
            })?;
            if json {
                print_json(&pr)?;
            } else {
                println!("tracked #{}  {}", pr.number, pr.url);
            }
        }
        PaneCmd::Report(_) => {}
    }
    Ok(())
}

/// Sends the command `make` builds for `pane`'s session and prints the
/// pane it opened.
pub(super) fn open_beside(
    client: &mut Client,
    pane: &str,
    make: fn(SessionId) -> Command,
) -> anyhow::Result<()> {
    let session = session_of(&client.model()?, pane_id(pane)?)?;
    if let ReplyBody::Tab { pane, .. } = client.command(make(session))? {
        println!("{pane}");
    }
    Ok(())
}

/// Sends `make`'s command for each of `panes` in turn, saying how each
/// went; fails when any was refused.
pub(super) fn for_each(
    client: &mut Client,
    panes: Vec<PaneId>,
    did: &str,
    make: impl Fn(PaneId) -> Command,
) -> anyhow::Result<()> {
    let mut refused = 0_usize;
    for pane in panes {
        match client.command(make(pane)) {
            Ok(_) => println!("{pane} {did}"),
            Err(e) => {
                eprintln!("{pane}: {e}");
                refused += 1;
            }
        }
    }
    if refused > 0 {
        let panes = if refused == 1 {
            "pane was"
        } else {
            "panes were"
        };
        anyhow::bail!("{refused} {panes} not {did}");
    }
    Ok(())
}

pub(super) fn pane_ids(panes: &[String]) -> anyhow::Result<Vec<PaneId>> {
    panes.iter().map(|p| pane_id(p)).collect()
}

/// Panes here running an agent that is not busy.
pub(super) fn idle_agents(model: &Model) -> Vec<PaneId> {
    model
        .panes
        .values()
        .filter(|p| {
            matches!(p.status, termada_proto::PaneStatus::Running { .. })
                && model
                    .sessions
                    .get(&p.session)
                    .is_some_and(|s| s.agent.is_some() && !s.busy())
        })
        .map(|p| p.id)
        .collect()
}

/// The session a pane shows.
pub(super) fn session_of(model: &Model, pane: PaneId) -> anyhow::Result<SessionId> {
    model
        .panes
        .get(&pane)
        .map(|p| p.session)
        .ok_or_else(|| anyhow!("no pane {pane}; list panes with `termada pane list`"))
}

/// Parses `--for` for `pane snooze`: when the snooze ends, if ever.
pub(super) fn snooze_until(text: &str, now_ms: i64) -> anyhow::Result<Option<i64>> {
    let bad = || {
        anyhow!(
            "cannot snooze for {text:?}: use a number with m, h, or d (`30m`), until-needed, or off"
        )
    };
    match text {
        "off" => return Ok(None),
        "until-needed" => return Ok(Some(i64::MAX)),
        _ => {}
    }
    let split = text.len().checked_sub(1).ok_or_else(bad)?;
    let (n, unit) = text.split_at(split);
    let n: i64 = n.parse().map_err(|_| bad())?;
    let unit_ms = match unit {
        "m" => 60_000,
        "h" => 3_600_000,
        "d" => 86_400_000,
        _ => return Err(bad()),
    };
    Ok(Some(now_ms.saturating_add(n.saturating_mul(unit_ms))))
}

/// Pulls the lines printed between the `pane run --wait` start and end
/// sentinels for `token`.
fn extract_run_output(pane_text: &str, token: &str, end_re: &Regex) -> String {
    let start_marker = format!("__TMD_B_{token}__");
    let lines: Vec<&str> = pane_text.lines().collect();
    let Some(end_idx) = lines.iter().rposition(|line| end_re.is_match(line)) else {
        return String::new();
    };
    let start_idx = lines[..end_idx]
        .iter()
        .rposition(|line| *line == start_marker)
        .map_or(0, |idx| idx + 1);
    let mut slice: Vec<&str> = lines[start_idx..end_idx].to_vec();
    // Our sentinel prints a leading `\n` so commands that omit a trailing
    // newline still put the end marker on its own line; drop the single
    // blank line it adds when the command already ended with a newline.
    if slice.last().is_some_and(|l| l.is_empty()) {
        slice.pop();
    }
    slice.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_run_output_reads_between_sentinels_ignoring_echoed_command() {
        let token = "tok123";
        let end_re = Regex::new(&format!(r"^__TMD_E_{token}:(-?[0-9]+)__$")).unwrap();
        let text = "\
$ printf '__TMD_B_%s__\\n' 'tok123'; echo hi; printf '\\n__TMD_E_%s:%d__\\n' 'tok123' $?
__TMD_B_tok123__
hi

__TMD_E_tok123:0__
$ ";
        assert_eq!(extract_run_output(text, token, &end_re), "hi");
    }
}
