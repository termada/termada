//! Commands on archiving sessions.

use crate::domain::*;

/// Decides a command `decide_command` routes here.
pub(in crate::domain) fn decide(
    model: &Model,
    command: &Command,
) -> Result<Decision, CommandError> {
    match command {
        // The bundle is written after this, off the core; `archived`
        // records it.
        Command::SessionArchive { session } => {
            if !model.archive_key_saved {
                return Err(invalid(
                    "save the archive's recovery key first: run `termada archive key`",
                ));
            }
            archivable(model, *session)?;
            Ok(done(Vec::new()))
        }
        Command::SessionDelete { session } => {
            if model.sessions.contains_key(session) {
                return Err(invalid(
                    "only archived sessions can be deleted; close the pane instead",
                ));
            }
            if !model.archived.contains_key(session) {
                return Err(CommandError::not_found("archived session", session));
            }
            Ok(done(vec![Event::ArchivedDeleted { session: *session }]))
        }
        // The key is made or read after this, off the core.
        Command::ArchiveKeyCreate => {
            if model.archive_key_saved {
                return Err(invalid(
                    "the recovery key was already saved; sessions can be archived",
                ));
            }
            Ok(done(Vec::new()))
        }
        // Recorded once the key is found, off the core.
        Command::ArchiveKeySaved => Ok(done(Vec::new())),
        // Planned again and removed off the core; `freed` records it.
        Command::ArchiveFree { sessions } => {
            if sessions.is_empty() {
                return Err(invalid("no sessions named: nothing to free"));
            }
            if let Some(s) = sessions.iter().find(|s| !model.archived.contains_key(s)) {
                return Err(invalid(format!("session {s} is not archived")));
            }
            Ok(done(Vec::new()))
        }
        // The files come back after this, off the core; `unarchived`
        // records it.
        Command::SessionUnarchive { session } => {
            unarchivable(model, *session)?;
            Ok(done(Vec::new()))
        }
        _ => Err(misrouted()),
    }
}
