//! Browse: the plugins published on GitHub under the `termada-plugin` topic,
//! from GitHub's repository search, which needs no account.

use std::time::Duration;

use serde::Deserialize;
use termada_proto::JobDone;
use termada_proto::plugin::PluginListing;

use crate::fetch::fetch;

/// The topic searched on GitHub.
const TOPICS: [&str; 1] = ["termada-plugin"];

/// The most one search answer may hold; 100 repositories take about 600 KiB.
const MAX_BYTES: usize = 4 << 20;

/// How long one search may take.
const LIMIT: Duration = Duration::from_secs(20);

/// One page of GitHub's search answer, with only the fields Browse shows.
#[derive(Deserialize)]
struct Found {
    items: Vec<Repo>,
}

#[derive(Deserialize)]
struct Repo {
    full_name: String,
    description: Option<String>,
    stargazers_count: u64,
    #[serde(default)]
    topics: Vec<String>,
}

/// Searches each topic for its 100 most starred repositories and lists
/// them together, most starred first.
pub(crate) fn find() -> Result<JobDone, String> {
    let mut found: Vec<PluginListing> = Vec::new();
    for topic in TOPICS {
        let url = format!(
            "https://api.github.com/search/repositories?q=topic:{topic}&sort=stars&order=desc&per_page=100"
        );
        let body = fetch(&url, MAX_BYTES, LIMIT).map_err(|e| {
            // GitHub answers 403 once an address has searched ten times
            // in a minute.
            if e.contains("403") {
                "GitHub's search limit is reached; try again in a minute".to_owned()
            } else {
                e
            }
        })?;
        let page: Found = serde_json::from_slice(&body)
            .map_err(|e| format!("cannot read GitHub's search answer: {e}"))?;
        for repo in page.items {
            if found.iter().any(|f| f.repo == repo.full_name) {
                continue;
            }
            found.push(PluginListing {
                termada: repo.topics.iter().any(|t| t == TOPICS[0]),
                repo: repo.full_name,
                description: repo.description.filter(|d| !d.trim().is_empty()),
                stars: repo.stargazers_count,
            });
        }
    }
    found.sort_by(|a, b| b.stars.cmp(&a.stars).then_with(|| a.repo.cmp(&b.repo)));
    Ok(JobDone::PluginListings(found))
}
