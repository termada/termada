//! `[archive]`: the stores archived sessions go to and the rules that pick
//! them. Keys stay in the secret store; only where a store is lives here.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use toml::{Table, Value};

use crate::{ConfigError, Reader, describe, expand_home};

/// `[archive]`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ArchiveConfig {
    /// `[[archive.store]]`, in file order.
    pub stores: Vec<StoreConfig>,
    /// The rule for projects no `[archive.projects]` entry covers.
    pub default: ArchiveRule,
    /// `[archive.projects."<folder>"]`: each folder, as written, to its rule.
    pub projects: BTreeMap<PathBuf, ArchiveRule>,
}

impl ArchiveConfig {
    /// The rule for a session in `project`: the deepest `[archive.projects]`
    /// folder holding it, else the default.
    pub fn rule_for(&self, project: &Path, home: &Path) -> &ArchiveRule {
        self.projects
            .iter()
            .map(|(folder, rule)| (expand_home(folder, home), rule))
            .filter(|(folder, _)| project.starts_with(folder))
            .max_by_key(|(folder, _)| folder.components().count())
            .map_or(&self.default, |(_, rule)| rule)
    }

    /// The store called `name`.
    pub fn store(&self, name: &str) -> Option<&StoreConfig> {
        self.stores.iter().find(|s| s.name == name)
    }
}

/// Where archived sessions from some projects go.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ArchiveRule {
    /// `send_to`: one or two store names; none keeps the archive on this
    /// machine only.
    pub stores: Vec<String>,
    /// `keep_local_days`: how long the local bundle stays once every store
    /// has a checked copy; none keeps it.
    pub keep_local_days: Option<u32>,
    /// `free_transcripts`: the agent's own files may be removed once a
    /// store has a checked copy, after a confirmed dry run.
    pub free_transcripts: bool,
    /// `auto_archive_days`: an agent session idle this many days is
    /// archived on its own; none never does.
    pub auto_archive_days: Option<u32>,
    /// `auto_archive_merged`: an idle agent session whose branch's pull
    /// request merged is archived on its own.
    pub auto_archive_merged: bool,
}

/// One `[[archive.store]]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreConfig {
    /// What rules and commands call it.
    pub name: String,
    /// Which service it is.
    pub kind: StoreKind,
    /// The bucket; empty for a paired machine.
    pub bucket: String,
    /// The paired machine, for `machine`: its name in `termada machine
    /// list`.
    pub machine: Option<String>,
    /// The bucket's region; R2 needs none.
    pub region: Option<String>,
    /// The service address, for `other`.
    pub endpoint: Option<String>,
    /// The Cloudflare account ID, for `r2`.
    pub account: Option<String>,
    /// Put before every object name; `termada/` unless set, and nothing
    /// for a paired machine.
    pub prefix: String,
    /// An AWS profile to take the key from instead of the secret store.
    pub profile: Option<String>,
}

impl StoreConfig {
    /// Where the files go: the bucket, or the paired machine's name.
    pub fn place(&self) -> &str {
        self.machine.as_deref().unwrap_or(&self.bucket)
    }

    /// The paired machine `machine` as the store `name`; it keeps files
    /// under their own names.
    pub fn machine(name: String, machine: String) -> Self {
        Self {
            name,
            kind: StoreKind::Machine,
            bucket: String::new(),
            machine: Some(machine),
            region: None,
            endpoint: None,
            account: None,
            prefix: String::new(),
            profile: None,
        }
    }
}

/// The services a store can be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreKind {
    /// Amazon S3.
    S3,
    /// Backblaze B2.
    B2,
    /// Cloudflare R2.
    R2,
    /// Any other S3-compatible service, reached at its endpoint.
    Other,
    /// A paired machine, reached over Termada Link.
    Machine,
}

impl StoreKind {
    /// The name the config file uses.
    pub fn name(self) -> &'static str {
        match self {
            Self::S3 => "s3",
            Self::B2 => "b2",
            Self::R2 => "r2",
            Self::Other => "other",
            Self::Machine => "machine",
        }
    }
}

const KINDS: [(&str, StoreKind); 5] = [
    ("s3", StoreKind::S3),
    ("b2", StoreKind::B2),
    ("r2", StoreKind::R2),
    ("other", StoreKind::Other),
    ("machine", StoreKind::Machine),
];

const STORE: &str = "archive.store";

/// The keys a rule takes, in `[archive]` and in each project's table.
const RULE_KEYS: [&str; 5] = [
    "send_to",
    "keep_local_days",
    "free_transcripts",
    "auto_archive_days",
    "auto_archive_merged",
];

impl Reader<'_> {
    pub(crate) fn archive(&mut self, root: &Table) -> Result<ArchiveConfig, ConfigError> {
        let mut archive = ArchiveConfig::default();
        let Some(t) = self.table(root, "", "archive")? else {
            return Ok(archive);
        };
        let known: Vec<&str> = ["store", "projects"].into_iter().chain(RULE_KEYS).collect();
        self.unknown(t, "archive", &known);
        archive.stores = self.stores(t)?;
        let names: Vec<&str> = archive.stores.iter().map(|s| s.name.as_str()).collect();
        archive.default = self.rule(t, "archive", "archive.send_to", &names)?;
        if let Some(projects) = self.table(t, "archive", "projects")? {
            for (folder, rule) in projects {
                let key = "archive.projects";
                if !folder.starts_with('/') && !folder.starts_with('~') {
                    return Err(self.bad(
                        key.into(),
                        format!("expected a folder starting with / or ~, got {folder:?}"),
                    ));
                }
                let Value::Table(rule) = rule else {
                    return Err(self.bad(
                        key.into(),
                        format!("expected a table for {folder:?}, got {}", describe(rule)),
                    ));
                };
                let prefix = format!("archive.projects.{folder:?}");
                let read = self.rule(rule, &prefix, key, &names)?;
                archive.projects.insert(PathBuf::from(folder), read);
            }
        }
        Ok(archive)
    }

    fn stores(&mut self, t: &Table) -> Result<Vec<StoreConfig>, ConfigError> {
        let items = match t.get("store") {
            None => return Ok(Vec::new()),
            Some(Value::Array(items)) => items,
            Some(other) => {
                return Err(self.bad(
                    STORE.into(),
                    format!("expected [[archive.store]] tables, got {}", describe(other)),
                ));
            }
        };
        let mut stores: Vec<StoreConfig> = Vec::new();
        for item in items {
            let Value::Table(s) = item else {
                return Err(self.bad(
                    STORE.into(),
                    format!("expected a table, got {}", describe(item)),
                ));
            };
            let store = self.store(s)?;
            if stores.iter().any(|o| o.name == store.name) {
                return Err(self.bad(
                    STORE.into(),
                    format!("two stores are named {:?}", store.name),
                ));
            }
            stores.push(store);
        }
        Ok(stores)
    }

    fn store(&mut self, s: &Table) -> Result<StoreConfig, ConfigError> {
        self.unknown(
            s,
            STORE,
            &[
                "name", "kind", "bucket", "machine", "region", "endpoint", "account", "prefix",
                "profile",
            ],
        );
        let name = self
            .string(s, STORE, "name")?
            .ok_or_else(|| self.bad(STORE.into(), "every store needs a name".into()))?;
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        {
            return Err(self.bad(
                STORE.into(),
                format!("{name:?}: a store name uses lowercase letters, digits, and dashes"),
            ));
        }
        let kind = self
            .choice(s, STORE, "kind", &KINDS)?
            .ok_or_else(|| self.bad(STORE.into(), format!("the store {name:?} needs a kind")))?;
        let needs = |what: &str| {
            self.bad(
                STORE.into(),
                format!("the {} store {name:?} needs {what}", kind.name()),
            )
        };
        if kind == StoreKind::Machine {
            return self.machine_store(s, name);
        }
        let bucket = self
            .string(s, STORE, "bucket")?
            .filter(|b| !b.is_empty())
            .ok_or_else(|| needs("a bucket"))?;
        let region = self.string(s, STORE, "region")?;
        let endpoint = self.string(s, STORE, "endpoint")?;
        let account = self.string(s, STORE, "account")?;
        match kind {
            StoreKind::S3 | StoreKind::B2 if region.is_none() => return Err(needs("a region")),
            StoreKind::R2 if account.is_none() => {
                return Err(needs("an account (the Cloudflare account ID)"));
            }
            StoreKind::Other if endpoint.is_none() => return Err(needs("an endpoint")),
            _ => {}
        }
        Ok(StoreConfig {
            name,
            kind,
            bucket,
            machine: None,
            region,
            endpoint,
            account,
            prefix: self
                .string(s, STORE, "prefix")?
                .unwrap_or_else(|| "termada/".into()),
            profile: self.string(s, STORE, "profile")?,
        })
    }

    /// A paired machine as a store: only its `machine`, which keeps the
    /// files under their own names.
    fn machine_store(&mut self, s: &Table, name: String) -> Result<StoreConfig, ConfigError> {
        let machine = self
            .string(s, STORE, "machine")?
            .filter(|m| !m.is_empty())
            .ok_or_else(|| {
                self.bad(
                    STORE.into(),
                    format!(
                        "the machine store {name:?} needs a machine: a name from `termada machine list`"
                    ),
                )
            })?;
        let cloud = [
            "bucket", "region", "endpoint", "account", "prefix", "profile",
        ];
        if let Some(key) = cloud.into_iter().find(|k| s.contains_key(*k)) {
            return Err(self.bad(
                STORE.into(),
                format!(
                    "the machine store {name:?} takes no {key}: it is reached over Termada Link"
                ),
            ));
        }
        Ok(StoreConfig::machine(name, machine))
    }

    /// A rule's `send_to` in `t`; `key` names it in messages.
    fn rule(
        &mut self,
        t: &Table,
        prefix: &str,
        key: &str,
        names: &[&str],
    ) -> Result<ArchiveRule, ConfigError> {
        if prefix != "archive" {
            self.unknown(t, prefix, &RULE_KEYS);
        }
        let stores = self.strings(t, prefix, "send_to")?.unwrap_or_default();
        if stores.len() > 2 {
            return Err(self.bad(
                key.into(),
                format!(
                    "{prefix}: a rule sends to one or two stores, not {}",
                    stores.len()
                ),
            ));
        }
        if let Some(missing) = stores.iter().find(|s| !names.contains(&s.as_str())) {
            return Err(self.bad(
                key.into(),
                format!("send_to names {missing:?}, which no [[archive.store]] defines"),
            ));
        }
        Ok(ArchiveRule {
            stores,
            keep_local_days: self.number(t, prefix, "keep_local_days", 0)?,
            free_transcripts: self.bool(t, prefix, "free_transcripts")?.unwrap_or(false),
            auto_archive_days: self.number(t, prefix, "auto_archive_days", 0)?,
            auto_archive_merged: self
                .bool(t, prefix, "auto_archive_merged")?
                .unwrap_or(false),
        })
    }
}
