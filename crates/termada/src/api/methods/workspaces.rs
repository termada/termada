//! API methods on workspaces.

use super::*;

pub(super) fn list(client: &mut Client) -> Answer {
    let (model, shown) = look(client)?;
    done(ResponseResult::WorkspaceList {
        workspaces: model
            .workspace_order
            .iter()
            .filter_map(|w| info::workspace(&model, &shown, *w))
            .collect(),
    })
}

pub(super) fn rename(client: &mut Client, p: termada_api::schema::WorkspaceRenameParams) -> Answer {
    let id = find_workspace(&client_model(client)?, &p.workspace_id)?;
    command(
        client,
        "workspace_rename_failed",
        Command::WorkspaceRename { id, label: p.label },
    )?;
    workspace_info(client, &id.to_string())
}

pub(super) fn move_workspace(
    client: &mut Client,
    p: termada_api::schema::WorkspaceMoveParams,
) -> Answer {
    let id = find_workspace(&client_model(client)?, &p.workspace_id)?;
    command(
        client,
        "workspace_move_failed",
        Command::WorkspaceMove {
            id,
            index: index(p.insert_index)?,
        },
    )?;
    workspace_info(client, &id.to_string())
}

pub(super) fn report_metadata(
    client: &mut Client,
    p: termada_api::schema::WorkspaceReportMetadataParams,
) -> Answer {
    let id = find_workspace(&client_model(client)?, &p.workspace_id)?;
    if p.source.trim().is_empty() {
        return Err(Fail::new(
            "invalid_metadata_source",
            "metadata needs a source",
        ));
    }
    let tokens =
        termada_proto::token_patch(p.tokens).map_err(|e| Fail::new("invalid_metadata_token", e))?;
    termada_proto::token_expiry(0, p.ttl_ms).map_err(|e| Fail::new("invalid_metadata_ttl", e))?;
    command(
        client,
        "metadata_token_limit",
        Command::WorkspaceTokens {
            id,
            tokens,
            ttl_ms: p.ttl_ms,
        },
    )?;
    ok()
}

pub(super) fn move_block(
    client: &mut Client,
    p: termada_api::schema::WorkspaceMoveBlockParams,
) -> Answer {
    let model = client_model(client)?;
    let order = moved_block(&model, &p.workspace_ids, p.before_workspace_id.as_deref())?;
    command(
        client,
        "workspace_move_block_failed",
        Command::WorkspaceReorder { order },
    )?;
    let (model, shown) = look(client)?;
    done(ResponseResult::WorkspaceList {
        workspaces: model
            .workspace_order
            .iter()
            .filter_map(|w| info::workspace(&model, &shown, *w))
            .collect(),
    })
}

pub(super) fn close(client: &mut Client, p: termada_api::schema::WorkspaceCloseParams) -> Answer {
    let id = find_workspace(&client_model(client)?, &p.workspace_id)?;
    command(
        client,
        "workspace_close_failed",
        Command::WorkspaceClose { id },
    )?;
    ok()
}
