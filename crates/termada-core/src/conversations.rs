//! Every agent conversation whose transcript is on this machine, live,
//! archived, or ended, for listing, searching and reading them. The
//! transcripts are those in each agent's home: the one the daemon's
//! environment names, and every other one a live or archived session's
//! transcript is in. What was read of them is kept in a file between
//! daemon starts, so the text of a transcript freed since stays
//! searchable while its session is archived.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use termada_agents::chat::{Kind, Said};
use termada_proto::{
    Model, PaneId, SessionFilter, SessionHit, SessionId, SessionTurn, SessionTurns, TurnMatch,
    fold, snippet,
};

use crate::chat::{Chats, Transcript, lock};

/// The kept file's format; a file of another is read as empty.
const FORMAT: u32 = 2;

/// How many turns a hit shows that hold a search's terms.
const MATCHES_SHOWN: usize = 3;

/// About how many characters a match's snippet shows.
const SNIPPET_CHARS: usize = 200;

/// About how many characters of a first prompt a hit shows.
const FIRST_PROMPT_CHARS: usize = 120;

/// The shortest start of an ID that names a conversation.
const ID_PREFIX_MIN: usize = 6;

/// The least time between writes of the kept file, which holds every
/// transcript read: tens of megabytes, while a running agent's transcript
/// grows between any two searches. What a crash loses is read again.
const SAVE_EVERY: std::time::Duration = std::time::Duration::from_secs(60);

#[derive(serde::Serialize, serde::Deserialize)]
struct Kept {
    format: u32,
    read: Vec<(PathBuf, Transcript)>,
}

/// What `file` kept of the transcripts read; empty when it holds none or
/// cannot be read.
pub(crate) fn load(file: &Path) -> HashMap<PathBuf, Arc<Mutex<Transcript>>> {
    let Ok(bytes) = std::fs::read(file) else {
        return HashMap::new();
    };
    match ciborium::from_reader::<Kept, _>(bytes.as_slice()) {
        Ok(kept) if kept.format == FORMAT => kept
            .read
            .into_iter()
            .map(|(path, read)| (path, Arc::new(Mutex::new(read))))
            .collect(),
        Ok(_) => HashMap::new(),
        Err(e) => {
            tracing::warn!(file = %file.display(), error = %e, "transcripts read are read again");
            HashMap::new()
        }
    }
}

/// Writes what was read of the transcripts to the kept file, readable by
/// the owner only.
fn save(chats: &Chats) {
    let Some(file) = &chats.kept_in else {
        return;
    };
    let entries: Vec<(PathBuf, Arc<Mutex<Transcript>>)> = lock(&chats.seen)
        .read
        .iter()
        .map(|(p, r)| (p.clone(), r.clone()))
        .collect();
    let kept = Kept {
        format: FORMAT,
        read: entries
            .into_iter()
            .map(|(path, read)| (path, lock(&read).clone()))
            .collect(),
    };
    let mut bytes = Vec::new();
    if let Err(e) = ciborium::into_writer(&kept, &mut bytes) {
        tracing::warn!(error = %e, "cannot keep the transcripts read");
        return;
    }
    if let Err(e) = termada_support::fs::write_private(file, &bytes) {
        tracing::warn!(file = %file.display(), error = %e, "cannot keep the transcripts read");
    }
}

/// The agent homes whose transcripts are listed: the daemon's own, and
/// those the transcripts of `model`'s live and archived sessions are in.
fn homes(model: &Model) -> BTreeSet<(Kind, PathBuf)> {
    let var = |name: &str| std::env::var_os(name);
    let mut homes = BTreeSet::new();
    for kind in Kind::ALL {
        let (name, default) = kind.home_var();
        let own = var(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| var("HOME").map(|h| PathBuf::from(h).join(default)));
        homes.extend(own.map(|h| (kind, h)));
    }
    let sessions = model
        .sessions
        .values()
        .chain(model.archived.values().map(|a| &a.session));
    for s in sessions {
        if let (Some(kind), Some(path)) = (
            s.agent.as_deref().and_then(Kind::of),
            s.agent_session_path.as_deref(),
        ) && let Some(home) = kind.home_of(path)
        {
            homes.insert((kind, home));
        }
    }
    homes
}

/// The conversation IDs of `model`'s archived sessions.
fn archived_ids(model: &Model) -> BTreeSet<&str> {
    model
        .archived
        .values()
        .filter_map(|a| a.session.agent_session_id.as_deref())
        .collect()
}

/// Reads what every transcript gained since it was last read, and keeps
/// it when any did, at most once a [`SAVE_EVERY`]. Forgets a transcript
/// that is gone unless its session is archived. Does nothing and returns
/// false while another refresh runs. Blocks on file reads.
pub fn refresh(chats: &Chats, model: &Model) -> bool {
    let mut saves = match chats.refreshing.try_lock() {
        Ok(saves) => saves,
        Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return false,
    };
    let mut listed: Vec<(PathBuf, Kind)> = Vec::new();
    for (kind, home) in homes(model) {
        listed.extend(kind.transcripts(&home).into_iter().map(|p| (p, kind)));
    }
    let archived = archived_ids(model);
    let started = std::time::Instant::now();
    let mut changed = false;
    let mut bytes = 0;
    let entries: Vec<(PathBuf, Arc<Mutex<Transcript>>)> = {
        let mut seen = lock(&chats.seen);
        let before = seen.read.len();
        seen.read.retain(|path, read| {
            path.is_file() || {
                let kind = lock(read).reader.kind();
                kind.id_of(path)
                    .is_some_and(|id| archived.contains(id.as_str()))
            }
        });
        changed |= seen.read.len() != before;
        for (path, kind) in &listed {
            seen.entry(path, *kind);
        }
        seen.read
            .iter()
            .map(|(p, r)| (p.clone(), r.clone()))
            .collect()
    };
    for (path, read) in entries {
        let mut read = lock(&read);
        let len = std::fs::metadata(&path).map(|m| m.len());
        if len.is_ok_and(|len| len != read.offset) {
            let was = read.offset;
            if read.catch_up(&path) {
                changed = true;
                bytes += read.offset.abs_diff(was);
            }
        }
    }
    saves.unsaved |= changed;
    if saves.unsaved && saves.at.is_none_or(|at| at.elapsed() >= SAVE_EVERY) {
        save(chats);
        *saves = crate::chat::Saves {
            unsaved: false,
            at: Some(std::time::Instant::now()),
        };
    }
    if changed {
        tracing::info!(
            transcripts = listed.len(),
            bytes,
            ms = started.elapsed().as_millis(),
            "transcripts read"
        );
    }
    true
}

/// Where a conversation is in Termada.
#[derive(Default, Clone, Copy)]
struct Place {
    pane: Option<PaneId>,
    archived: Option<SessionId>,
}

/// Where each conversation `model` knows of is, by the agent's ID for it.
fn places(model: &Model) -> HashMap<&str, Place> {
    let mut places: HashMap<&str, Place> = HashMap::new();
    for s in model.sessions.values() {
        if let Some(id) = s.agent_session_id.as_deref() {
            places.entry(id).or_default().pane = Some(s.pane);
        }
    }
    for (archived, a) in &model.archived {
        if let Some(id) = a.session.agent_session_id.as_deref() {
            places.entry(id).or_default().archived = Some(*archived);
        }
    }
    places
}

/// A conversation's hit, without matches.
fn hit(path: &Path, read: &Transcript, id: String, place: Place) -> SessionHit {
    let about = read.reader.about();
    let turns = read.reader.turns();
    SessionHit {
        id,
        agent: read.reader.kind().agent().to_owned(),
        transcript: path.to_path_buf(),
        folder: about.folder.clone(),
        branch: about.branch.clone(),
        title: about.title.clone(),
        first_prompt: turns
            .first()
            .map(|t| snippet(&t.prompt, &[], FIRST_PROMPT_CHARS)),
        first_ms: about.first_ms,
        last_ms: about.last_ms,
        turns: u32::try_from(turns.len()).unwrap_or(u32::MAX),
        pane: place.pane,
        archived: place.archived,
        matches: Vec::new(),
        matched_turns: 0,
    }
}

/// How many of `terms` `text` holds; `text` is folded.
fn held(text: &str, terms: &[String]) -> usize {
    terms.iter().filter(|t| text.contains(t.as_str())).count()
}

/// The turns of `turns` holding any of `terms`, those holding the most
/// first and the newest among them, and whether every term is in them or
/// in `fields`. `fields` and `terms` are folded.
fn matching(turns: &[Said], fields: &str, terms: &[String]) -> (Vec<TurnMatch>, u32, bool) {
    let mut all = vec![false; terms.len()];
    let mut note = |text: &str| {
        for (i, t) in terms.iter().enumerate() {
            all[i] |= text.contains(t.as_str());
        }
    };
    note(fields);
    let mut found: Vec<(usize, usize, TurnMatch)> = Vec::new();
    for (i, t) in turns.iter().enumerate() {
        let prompt = fold(&t.prompt);
        let reply = fold(&t.said);
        note(&prompt);
        note(&reply);
        let (in_prompt, in_reply) = (held(&prompt, terms), held(&reply, terms));
        let most = in_prompt.max(in_reply);
        if most == 0 {
            continue;
        }
        let (text, in_reply) = if in_prompt >= in_reply {
            (&t.prompt, false)
        } else {
            (&t.said, true)
        };
        found.push((
            most,
            i,
            TurnMatch {
                turn: u32::try_from(i + 1).unwrap_or(u32::MAX),
                in_reply,
                snippet: snippet(text, terms, SNIPPET_CHARS),
            },
        ));
    }
    let count = u32::try_from(found.len()).unwrap_or(u32::MAX);
    found.sort_by_key(|(most, i, _)| std::cmp::Reverse((*most, *i)));
    let shown = found
        .into_iter()
        .take(MATCHES_SHOWN)
        .map(|(_, _, m)| m)
        .collect();
    (shown, count, all.iter().all(|a| *a))
}

/// The snapshot of every transcript read: its path and its read.
fn entries(chats: &Chats) -> Vec<(PathBuf, Arc<Mutex<Transcript>>)> {
    lock(&chats.seen)
        .read
        .iter()
        .map(|(p, r)| (p.clone(), r.clone()))
        .collect()
}

/// The conversations `filter` asks for, newest first, and whether more
/// matched than its limit. Blocks while transcripts are read.
pub fn sessions(chats: &Chats, model: &Model, filter: &SessionFilter) -> (Vec<SessionHit>, bool) {
    let places = places(model);
    let folder = filter.folder.as_deref().map(fold);
    let terms: Vec<String> = filter.terms.iter().map(|t| fold(t)).collect();
    let mut hits = Vec::new();
    for (path, read) in entries(chats) {
        let read = lock(&read);
        let kind = read.reader.kind();
        if read.reader.turns().is_empty()
            || filter.agent.as_deref().is_some_and(|a| a != kind.agent())
        {
            continue;
        }
        let Some(id) = kind.id_of(&path) else {
            continue;
        };
        let place = places.get(id.as_str()).copied().unwrap_or_default();
        let mut hit = hit(&path, &read, id, place);
        if filter
            .before_ms
            .is_some_and(|before| hit.last_ms.is_none_or(|last| last >= before))
        {
            continue;
        }
        let folder_text = hit
            .folder
            .as_deref()
            .map(|f| fold(&f.to_string_lossy()))
            .unwrap_or_default();
        if folder.as_deref().is_some_and(|f| !folder_text.contains(f)) {
            continue;
        }
        if !terms.is_empty() {
            let fields = fold(&format!(
                "{}\n{folder_text}\n{}\n{}",
                hit.title.as_deref().unwrap_or_default(),
                hit.branch.as_deref().unwrap_or_default(),
                hit.id
            ));
            let (shown, count, every) = matching(read.reader.turns(), &fields, &terms);
            if !every {
                continue;
            }
            hit.matches = shown;
            hit.matched_turns = count;
        }
        hits.push(hit);
    }
    hits.sort_by_key(|h| std::cmp::Reverse(h.last_ms));
    let limit = usize::try_from(filter.limit).unwrap_or(usize::MAX);
    let more = hits.len() > limit;
    hits.truncate(limit);
    (hits, more)
}

/// `count` turns of the conversation whose ID is or starts with `id`,
/// from turn `from` (from 1), or its newest `count` without it.
pub fn turns(
    chats: &Chats,
    model: &Model,
    id: &str,
    from: Option<u32>,
    count: u32,
) -> Result<SessionTurns, String> {
    let id = id.trim();
    if id.len() < ID_PREFIX_MIN {
        return Err(format!(
            "a session's ID, or at least its first {ID_PREFIX_MIN} characters"
        ));
    }
    let mut named: Vec<(PathBuf, Arc<Mutex<Transcript>>, String)> = entries(chats)
        .into_iter()
        .filter_map(|(path, read)| {
            let found = lock(&read).reader.kind().id_of(&path)?;
            found.starts_with(id).then_some((path, read, found))
        })
        .collect();
    named.sort_by_key(|(_, read, _)| std::cmp::Reverse(lock(read).reader.about().last_ms));
    let ids: BTreeSet<&str> = named.iter().map(|(_, _, f)| f.as_str()).collect();
    let (path, read, found) = match ids.len() {
        0 => return Err(format!("no session's ID starts with {id} on this machine")),
        1 => named.swap_remove(0),
        n => {
            return Err(format!(
                "{n} sessions' IDs start with {id}; give more of it"
            ));
        }
    };
    let mut read = lock(&read);
    if path.is_file() {
        read.catch_up(&path);
    }
    let place = places(model)
        .get(found.as_str())
        .copied()
        .unwrap_or_default();
    let all = read.reader.turns();
    let total = all.len();
    let count = usize::try_from(count).unwrap_or(usize::MAX);
    let start = match from {
        Some(n) => usize::try_from(n).unwrap_or(usize::MAX).saturating_sub(1),
        None => total.saturating_sub(count),
    }
    .min(total);
    let end = start.saturating_add(count).min(total);
    let shown = all[start..end]
        .iter()
        .enumerate()
        .map(|(i, t)| SessionTurn {
            number: u32::try_from(start + i + 1).unwrap_or(u32::MAX),
            at_ms: t.at_ms,
            prompt: t.prompt.clone(),
            reply: t.said.clone(),
            compacted: t.compacted,
        })
        .collect();
    Ok(SessionTurns {
        session: hit(&path, &read, found, place),
        turns: shown,
    })
}

/// How long the transcripts go unread between refreshes nobody asked for.
const REFRESH_EVERY: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// Reads every transcript now and again every [`REFRESH_EVERY`], so the
/// first search after a start waits on no long read, and what a session
/// said is kept before an archive rule frees its transcript.
pub(crate) async fn keep_reading(chats: Arc<Chats>, store: crate::store::Store) {
    loop {
        match store.model().await {
            Ok(model) => {
                let chats = chats.clone();
                let _ = crate::blocking(move || Ok(refresh(&chats, &model))).await;
            }
            Err(e) => tracing::warn!(error = %e, "cannot read the model to read transcripts"),
        }
        tokio::time::sleep(REFRESH_EVERY).await;
    }
}
