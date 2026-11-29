//! How events change archived sessions.

use super::*;

impl Model {
    /// Applies an event `Model::apply` routes here.
    pub(super) fn apply_archive(&mut self, event: &Event) {
        match event {
            Event::ArchivedDeleted { session } => {
                self.archived.remove(session);
                self.turns.retain(|_, t| t.session != *session);
            }
            Event::ArchiveKeySaved => self.archive_key_saved = true,
            Event::ArchiveUploadStarted {
                session,
                store,
                upload_id,
            } => {
                if let Some(u) = self.upload_mut(session, store) {
                    u.upload_id.clone_from(upload_id);
                    u.parts.clear();
                    u.verified_ms = None;
                    u.error = None;
                }
            }
            Event::ArchivePartUploaded {
                session,
                store,
                part,
                id,
            } => {
                if let Some(u) = self.upload_mut(session, store)
                    && usize::try_from(*part).ok() == Some(u.parts.len() + 1)
                {
                    u.parts.push(id.clone());
                }
            }
            Event::ArchiveUploadVerified {
                session,
                store,
                at_ms,
            } => {
                if let Some(u) = self.upload_mut(session, store) {
                    u.verified_ms = Some(*at_ms);
                    u.upload_id = None;
                    u.parts.clear();
                    u.error = None;
                }
            }
            Event::ArchiveUploadFailed {
                session,
                store,
                reason,
                ..
            } => {
                if let Some(u) = self.upload_mut(session, store) {
                    u.error = Some(reason.clone());
                }
            }
            Event::ArchiveFreed { session, at_ms, .. } => {
                if let Some(a) = self.archived.get_mut(session) {
                    a.freed_ms = Some(*at_ms);
                }
            }
            Event::ArchiveBundleRemoved { session, at_ms } => {
                if let Some(a) = self.archived.get_mut(session) {
                    a.bundle_removed_ms = Some(*at_ms);
                }
            }
            // `Model::apply` names every event, so none is lost here.
            _ => {}
        }
    }
}
