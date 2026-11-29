//! Commands on what comes from outside: plugins and peers.

use crate::domain::*;

/// Decides a command `decide_command` routes here.
pub(in crate::domain) fn decide(
    model: &Model,
    command: &Command,
    _now_ms: i64,
) -> Result<Decision, CommandError> {
    match command {
        Command::PeerPair { peer } => {
            let fingerprint_ok = peer.fingerprint.len() == 64
                && peer.fingerprint.bytes().all(|b| b.is_ascii_hexdigit());
            if !fingerprint_ok || peer.name.trim().is_empty() {
                return Err(invalid(
                    "a paired device needs a name and a 64-digit key fingerprint",
                ));
            }
            if model.peers.get(&peer.fingerprint) == Some(peer) {
                return Ok(done(Vec::new()));
            }
            if model
                .peers
                .values()
                .any(|p| p.name == peer.name && p.fingerprint != peer.fingerprint)
            {
                return Err(invalid(format!(
                    "another device is already paired as {0}: pair under another name with \
                     --name, or run `termada machine revoke {0}` on the machine first",
                    peer.name
                )));
            }
            Ok(done(vec![Event::PeerPaired { peer: peer.clone() }]))
        }
        Command::PeerRevoke { peer } => {
            let found = model
                .peers
                .values()
                .find(|p| p.name == *peer || p.fingerprint == *peer)
                .ok_or_else(|| CommandError::Invalid {
                    reason: format!(
                        "no device named {peer} is paired with this machine; see `termada machine inbound`"
                    ),
                })?;
            Ok(done(vec![Event::PeerRevoked {
                fingerprint: found.fingerprint.clone(),
            }]))
        }
        Command::PluginRegister { plugin } => {
            if plugin.plugin_id.trim().is_empty() {
                return Err(invalid("a plugin needs an id"));
            }
            if model.plugins.get(&plugin.plugin_id) == Some(plugin.as_ref()) {
                return Ok(done(Vec::new()));
            }
            Ok(done(vec![Event::PluginRegistered {
                plugin: plugin.clone(),
            }]))
        }
        Command::PluginRemove { id } => {
            if !model.plugins.contains_key(id) {
                return Err(no_plugin(id));
            }
            let mut events = vec![Event::PluginRemoved { id: id.clone() }];
            events.extend(drop_plugin_view(model, id));
            Ok(done(events))
        }
        Command::PluginEnable { id, enabled } => {
            let plugin = model.plugins.get(id).ok_or_else(|| no_plugin(id))?;
            if plugin.enabled == *enabled {
                return Ok(done(Vec::new()));
            }
            let mut events = vec![Event::PluginEnabled {
                id: id.clone(),
                enabled: *enabled,
            }];
            if !*enabled {
                events.extend(drop_plugin_view(model, id));
            }
            Ok(done(events))
        }
        Command::PluginFailed { id, failure } => {
            model.plugins.get(id).ok_or_else(|| no_plugin(id))?;
            // The same failure within a minute is not recorded, so a hook
            // that fails on every event adds one event a minute.
            let same = model.plugin_failures.get(id).is_some_and(|f| {
                f.what == failure.what
                    && f.why == failure.why
                    && failure.at_ms.saturating_sub(f.at_ms) < 60_000
            });
            Ok(done(
                (!same)
                    .then(|| Event::PluginFailed {
                        id: id.clone(),
                        failure: failure.clone(),
                    })
                    .into_iter()
                    .collect(),
            ))
        }
        _ => Err(misrouted()),
    }
}
