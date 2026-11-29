//! How events change what comes from outside: plugins and peers.

use super::*;

impl Model {
    /// Applies an event `Model::apply` routes here.
    pub(super) fn apply_outside(&mut self, event: &Event) {
        match event {
            Event::PeerPaired { peer } => {
                // Logs from before names were unique can pair a new key
                // under a name in use; the newest stands.
                self.peers.retain(|_, p| p.name != peer.name);
                self.peers.insert(peer.fingerprint.clone(), peer.clone());
            }
            Event::PeerRevoked { fingerprint } => {
                self.peers.remove(fingerprint);
            }
            Event::PluginRegistered { plugin } => {
                self.plugin_failures.remove(&plugin.plugin_id);
                self.plugins
                    .insert(plugin.plugin_id.clone(), plugin.as_ref().clone());
            }
            Event::PluginRemoved { id } => {
                self.plugin_failures.remove(id);
                self.plugins.remove(id);
            }
            Event::PluginFailed { id, failure } => {
                if self.plugins.contains_key(id) {
                    self.plugin_failures.insert(id.clone(), failure.clone());
                }
            }
            Event::PluginEnabled { id, enabled } => {
                if let Some(plugin) = self.plugins.get_mut(id) {
                    plugin.enabled = *enabled;
                }
            }
            // `Model::apply` names every event, so none is lost here.
            _ => {}
        }
    }
}
