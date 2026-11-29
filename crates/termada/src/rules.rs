//! `termada agent rules`: where each agent's detection rules come from,
//! built in, the signed catalog, or a file in `manifests`, and the last
//! catalog check.

use std::fmt::Write as _;

use termada_proto::{Job, JobDone, RulesFrom, RulesReport};

use crate::client::{Client, ago};

/// The detection rules of the daemon `client` reaches.
pub fn rules_from(client: &mut Client, check: bool) -> anyhow::Result<RulesReport> {
    match client.run(Job::Rules { check })? {
        JobDone::Rules(report) => Ok(report),
        other => anyhow::bail!("the daemon answered {other:?}"),
    }
}

/// What `termada agent rules` prints: one line per agent, then the
/// last catalog check.
pub fn rules_text(report: &RulesReport, now_ms: i64) -> String {
    let mut out = String::new();
    for a in &report.agents {
        let line = match (&a.from, &a.version) {
            (RulesFrom::File(path), _) => format!("from {}", path.display()),
            (RulesFrom::Catalog, Some(v)) => format!("{v} from the catalog"),
            (RulesFrom::Catalog, None) => "from the catalog".to_owned(),
            (RulesFrom::BuiltIn, Some(v)) => format!("{v} built in"),
            (RulesFrom::BuiltIn, None) => "no screen rules; its hooks report".to_owned(),
        };
        let _ = writeln!(out, "{:<16}{line}", a.agent);
    }
    let _ = writeln!(out, "{}", catalog_line(report, now_ms));
    out
}

/// Where agents' rules come from in brief, and the last catalog check.
pub fn rules_summary(report: &RulesReport, now_ms: i64) -> String {
    let named = |catalog: bool| -> Vec<&str> {
        report
            .agents
            .iter()
            .filter(|a| match a.from {
                RulesFrom::Catalog => catalog,
                RulesFrom::File(_) => !catalog,
                RulesFrom::BuiltIn => false,
            })
            .map(|a| a.agent.as_str())
            .collect()
    };
    let mut parts = Vec::new();
    for (names, from) in [
        (named(true), "from the catalog"),
        (named(false), "from files"),
    ] {
        if !names.is_empty() {
            parts.push(format!("{} {from}", names.join(", ")));
        }
    }
    if parts.is_empty() {
        parts.push("built in".to_owned());
    }
    format!("{}; {}", parts.join("; "), catalog_line(report, now_ms))
}

/// One line on the last catalog check.
pub fn catalog_line(report: &RulesReport, now_ms: i64) -> String {
    match (report.checked_ms, &report.outcome) {
        (Some(at), Some(outcome)) => {
            let when = ago(now_ms, at);
            format!("catalog checked {when}: {outcome}")
        }
        _ => "catalog not checked yet; `termada agent rules --check` checks now".to_owned(),
    }
}
