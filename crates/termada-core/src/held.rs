//! Names held by open connections, each with a count, so a name stays
//! held while any connection holding it is open, such as paired devices
//! with a window attached here.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use tokio::sync::watch;

/// The names held now, each with how many connections hold it.
#[derive(Debug, Clone)]
pub struct Held(Arc<watch::Sender<BTreeMap<String, usize>>>);

impl Default for Held {
    fn default() -> Self {
        Self(Arc::new(watch::channel(BTreeMap::new()).0))
    }
}

impl Held {
    /// Holds `name` until the guard drops.
    pub fn enter(&self, name: String) -> HeldGuard {
        self.0
            .send_modify(|names| *names.entry(name.clone()).or_default() += 1);
        HeldGuard {
            held: self.clone(),
            name,
        }
    }

    /// The names held now.
    pub fn names(&self) -> HashSet<String> {
        self.0.borrow().keys().cloned().collect()
    }
}

/// One connection's hold on a name; dropping it lets go.
#[derive(Debug)]
pub struct HeldGuard {
    held: Held,
    name: String,
}

impl Drop for HeldGuard {
    fn drop(&mut self) {
        self.held.0.send_modify(|names| {
            if let Some(count) = names.get_mut(&self.name) {
                *count -= 1;
                if *count == 0 {
                    names.remove(&self.name);
                }
            }
        });
    }
}
