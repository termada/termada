//! API methods on tabs.

use super::*;

pub(super) fn list(client: &mut Client, p: termada_api::schema::TabListParams) -> Answer {
    let (model, shown) = look(client)?;
    let only = p
        .workspace_id
        .map(|w| find_workspace(&model, &w))
        .transpose()?;
    done(ResponseResult::TabList {
        tabs: model
            .workspace_order
            .iter()
            .filter(|w| only.is_none_or(|o| o == **w))
            .filter_map(|w| model.workspaces.get(w))
            .flat_map(|ws| ws.tabs.iter())
            .filter_map(|t| info::tab(&model, &shown, *t))
            .collect(),
    })
}

pub(super) fn rename(client: &mut Client, p: termada_api::schema::TabRenameParams) -> Answer {
    let id = find_tab(&client_model(client)?, &p.tab_id)?;
    command(
        client,
        "tab_rename_failed",
        Command::TabRename {
            id,
            label: Some(p.label).filter(|l| !l.is_empty()),
        },
    )?;
    tab_info(client, &id.to_string())
}

pub(super) fn move_tab(client: &mut Client, p: termada_api::schema::TabMoveParams) -> Answer {
    let model = client_model(client)?;
    let id = find_tab(&model, &p.tab_id)?;
    let workspace = model
        .tabs
        .get(&id)
        .map(|t| t.workspace)
        .ok_or_else(|| Fail::new("tab_not_found", format!("no tab {id}")))?;
    command(
        client,
        "tab_move_failed",
        Command::TabMove {
            tab: id,
            workspace,
            index: index(p.insert_index)?,
        },
    )?;
    tab_info(client, &id.to_string())
}
