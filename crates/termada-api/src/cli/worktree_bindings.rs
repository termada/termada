// Adapted from Herdr's `src/cli/worktree_bindings.rs` (Copyright Herdr contributors,
// Apache-2.0; see NOTICE). Changes: tests removed, and usage lines name the program it runs as.

use clap::Command;

use crate::schema::worktrees::{
    WorktreeCreateProjection, WorktreeListProjection, WorktreeOpenProjection,
    WorktreeRemoveProjection,
};
use crate::schema::{Method, Request};

use super::super::projection::{self, Input, Leaf, ParseError};

pub(crate) fn path(name: &'static str) -> Input<Option<String>> {
    Input::value(name, "PATH", |slot, value| {
        *slot = Some(super::normalize_path_arg(value)?);
        Ok(())
    })
    .path()
}

const LEAVES: [Leaf; 4] = [
    Leaf {
        name: "list",
        about: "List worktree workspaces",
        id: "cli:worktree:list",
        arguments: WorktreeListProjection::arguments,
        method: |matches| WorktreeListProjection::from_matches(matches).map(Method::WorktreeList),
    },
    Leaf {
        name: "create",
        about: "Create and open a Git worktree",
        id: "cli:worktree:create",
        arguments: WorktreeCreateProjection::arguments,
        method: |matches| {
            WorktreeCreateProjection::from_matches(matches).map(Method::WorktreeCreate)
        },
    },
    Leaf {
        name: "open",
        about: "Open an existing Git worktree",
        id: "cli:worktree:open",
        arguments: WorktreeOpenProjection::arguments,
        method: |matches| WorktreeOpenProjection::from_matches(matches).map(Method::WorktreeOpen),
    },
    Leaf {
        name: "remove",
        about: "Remove a worktree checkout",
        id: "cli:worktree:remove",
        arguments: WorktreeRemoveProjection::arguments,
        method: |matches| {
            WorktreeRemoveProjection::from_matches(matches).map(Method::WorktreeRemove)
        },
    },
];

pub(crate) fn command() -> Command {
    Command::new("worktree")
        .about("Manage Git worktree-backed workspaces")
        .subcommand_required(true)
        .subcommands(LEAVES.iter().map(Leaf::command))
        .mut_subcommand("open", |open| {
            open.group(
                clap::ArgGroup::new("open_target")
                    .args(["path", "branch"])
                    .required(true),
            )
        })
}

pub(crate) fn request(args: &[String]) -> Result<Request, ParseError> {
    projection::group_request(command(), &LEAVES, args)
}
