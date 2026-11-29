//! API methods on panes.

use super::*;

pub(super) fn current(client: &mut Client, p: termada_api::schema::PaneCurrentParams) -> Answer {
    let (model, shown) = look(client)?;
    let pane = match p.caller_pane_id {
        Some(caller) => find_pane(&model, &caller)?,
        None => shown
            .pane
            .ok_or_else(|| Fail::new("pane_not_found", "no window shows a pane"))?,
    };
    done(ResponseResult::PaneCurrent {
        pane: gone(info::pane(&model, &shown, pane), "pane")?,
    })
}

pub(super) fn link_resolve(
    client: &mut Client,
    p: termada_api::schema::PaneLinkActivateParams,
) -> Answer {
    let (_, link) = pane_link(client, &p)?;
    done(ResponseResult::PaneLinkResolved {
        regions: link
            .into_iter()
            .map(|l| PaneLinkRegion {
                row: l.row,
                start_col: l.start_col,
                end_col: l.end_col,
            })
            .collect(),
    })
}

pub(super) fn link_activate(
    paths: &Paths,
    client: &mut Client,
    caller: Option<u32>,
    p: termada_api::schema::PaneLinkActivateParams,
) -> Answer {
    let (pane, link) = pane_link(client, &p)?;
    let url = link.map(|l| l.url);
    let handled = match &url {
        Some(url) => plugins::link_handler(paths, client, pane, url, caller)?,
        None => false,
    };
    done(ResponseResult::PaneLinkActivated { url, handled })
}

pub(super) fn rename(client: &mut Client, p: termada_api::schema::PaneRenameParams) -> Answer {
    let id = find_pane(&client_model(client)?, &p.pane_id)?;
    script::rename(client, id, p.label.filter(|l| !l.is_empty()))
        .map_err(|e| Fail::new("pane_rename_failed", e))?;
    pane_info(client, &id.to_string())
}

pub(super) fn process_info(
    client: &mut Client,
    p: termada_api::schema::PaneProcessInfoParams,
) -> Answer {
    let (model, shown) = look(client)?;
    let pane = layouts::pane_of(&model, &shown, p.pane_id.as_deref())?;
    done(ResponseResult::PaneProcessInfo {
        process_info: gone(info::process(&model, pane), "pane")?,
    })
}

pub(super) fn scroll(client: &mut Client, p: termada_api::schema::PaneScrollParams) -> Answer {
    let pane = find_pane(&client_model(client)?, &p.pane_id)?;
    // The daemon scrolls a pane by lines from where it is: to the
    // bottom, then up by the offset, in order on one connection.
    let up = i32::try_from(p.offset_from_bottom).unwrap_or(i32::MAX);
    for lines in [-i32::MAX, up] {
        client
            .send(&termada_proto::ClientMsg::Scroll { pane, lines })
            .map_err(|e| Fail::new("pane_scroll_failed", e))?;
    }
    pane_info(client, &p.pane_id)
}

pub(super) fn read_pane(client: &mut Client, p: termada_api::schema::PaneReadParams) -> Answer {
    let model = client_model(client)?;
    let pane = find_pane(&model, &p.pane_id)?;
    read(client, &model, pane, p.source, p.lines, p.format)
        .map(|read| ResponseResult::PaneRead { read })
}

pub(super) fn send_input(
    client: &mut Client,
    p: termada_api::schema::PaneSendInputParams,
) -> Answer {
    let pane = find_pane(&client_model(client)?, &p.pane_id)?;
    if !p.text.is_empty() {
        send_text(client, pane, p.text)?;
    }
    if !p.keys.is_empty() {
        send_keys(client, pane, &p.keys)?;
    }
    ok()
}

pub(super) fn wait_for_output(
    client: &mut Client,
    p: termada_api::schema::PaneWaitForOutputParams,
) -> Answer {
    let model = client_model(client)?;
    let pane = find_pane(&model, &p.pane_id)?;
    let pattern = match &p.r#match {
        OutputMatch::Substring { value } => Regex::new(&regex::escape(value)),
        OutputMatch::Regex { value } => Regex::new(value),
    }
    .map_err(|e| Fail::new("invalid_params", e))?;
    let lines = lines_for(p.source, p.lines);
    let (_, line) = script::wait_output(client, pane, &pattern, lines, p.timeout_ms)
        .map_err(|e| Fail::new("timeout", e))?;
    let read = read(client, &model, pane, p.source, p.lines, ReadFormat::Text)?;
    done(ResponseResult::OutputMatched {
        pane_id: pane.to_string(),
        revision: 0,
        matched_line: Some(line),
        read,
    })
}
