//! The Archive storage screen: the stores from the config, a form that
//! adds one, a probe, and removal after a question. The work runs on a
//! worker thread through [`Effect::Storage`], so a key typed here goes to
//! the secret store from this process, never the daemon.

use termada_archive::store::Credentials;
use termada_config::{StoreConfig, StoreKind};
use termada_proto::{KeyCode, KeyInput, KeyKind, Mods};

use super::{Effect, StorageDone, StorageJob};
use crate::view::{
    ClientView, Confirmed, FORM_KINDS, FormField, FormStatus, Overlay, Prompt, StoreForm,
};

/// Opens the screen.
pub(super) fn open(view: &mut ClientView) {
    view.overlay = Some(Overlay::Storage { cursor: 0 });
}

/// A key on the store list: arrows move, `a` adds, `p` probes, `d`
/// removes after a question, `Esc` closes.
pub(super) fn list_key(view: &mut ClientView, cursor: usize, key: &KeyInput) -> Vec<Effect> {
    let names: Vec<String> = view
        .config
        .config
        .archive
        .stores
        .iter()
        .map(|s| s.name.clone())
        .collect();
    let chosen = names.get(cursor).cloned();
    let stay = |view: &mut ClientView, cursor| view.overlay = Some(Overlay::Storage { cursor });
    match key.code {
        KeyCode::Esc => view.overlay = None,
        KeyCode::Up | KeyCode::Char('k') => stay(view, cursor.saturating_sub(1)),
        KeyCode::Down | KeyCode::Char('j') => {
            stay(view, (cursor + 1).min(names.len().saturating_sub(1)));
        }
        KeyCode::Char('a') => view.overlay = Some(Overlay::StoreForm(StoreForm::new())),
        KeyCode::Char('p') => {
            stay(view, cursor);
            if let Some(name) = chosen {
                view.tell(format!("testing store {name}…"));
                return vec![Effect::Storage(StorageJob::Probe(name))];
            }
        }
        KeyCode::Char('d') => match chosen {
            Some(name) => {
                view.overlay = None;
                view.prompt = Some(Prompt::Confirm {
                    question: format!("remove store {name} and its key?"),
                    on_yes: Confirmed::RemoveStore(name),
                });
            }
            None => stay(view, cursor),
        },
        _ => stay(view, cursor),
    }
    Vec::new()
}

/// A key in the add form: `Tab` and the arrows move between fields, left
/// and right choose the kind, `Enter` on the last field or `Ctrl-S`
/// submits, `Esc` goes back to the list. Keys wait while the store is
/// tested.
pub(super) fn form_key(view: &mut ClientView, mut form: StoreForm, key: &KeyInput) -> Vec<Effect> {
    if key.kind == KeyKind::Release {
        view.overlay = Some(Overlay::StoreForm(form));
        return Vec::new();
    }
    if key.code == KeyCode::Esc {
        open(view);
        return Vec::new();
    }
    if form.status == FormStatus::Testing {
        view.overlay = Some(Overlay::StoreForm(form));
        return Vec::new();
    }
    let fields = form.fields();
    let at = fields.iter().position(|f| *f == form.focus).unwrap_or(0);
    let last = at + 1 == fields.len();
    let mut effects = Vec::new();
    match key.code {
        KeyCode::Char('s') if key.mods.contains(Mods::CTRL) => effects = submit(&mut form),
        KeyCode::Enter if last => effects = submit(&mut form),
        KeyCode::Tab | KeyCode::Down | KeyCode::Enter => {
            form.focus = fields[(at + 1) % fields.len()]
        }
        KeyCode::BackTab | KeyCode::Up => {
            form.focus = fields[(at + fields.len() - 1) % fields.len()];
        }
        KeyCode::Left | KeyCode::Right if form.focus == FormField::Kind => {
            let i = FORM_KINDS.iter().position(|k| *k == form.kind).unwrap_or(0);
            let step = if key.code == KeyCode::Right {
                1
            } else {
                FORM_KINDS.len() - 1
            };
            form.kind = FORM_KINDS[(i + step) % FORM_KINDS.len()];
        }
        KeyCode::Backspace => {
            if let Some(text) = form.text_mut(form.focus) {
                text.pop();
            }
        }
        KeyCode::Char(c) if !key.mods.contains(Mods::CTRL) && !key.mods.contains(Mods::ALT) => {
            if let Some(text) = form.text_mut(form.focus) {
                text.push(c);
            }
        }
        _ => {}
    }
    view.overlay = Some(Overlay::StoreForm(form));
    effects
}

/// Pasted text goes into the focused field, one line of it, never to the
/// pane behind the form.
pub(super) fn paste(view: &mut ClientView, mut form: StoreForm, text: &str) {
    if form.status != FormStatus::Testing
        && let Some(field) = form.text_mut(form.focus)
    {
        field.extend(text.chars().filter(|c| !c.is_control()));
    }
    view.overlay = Some(Overlay::StoreForm(form));
}

/// The store and key the form describes, sent to be tested and saved; a
/// form missing something says what instead.
fn submit(form: &mut StoreForm) -> Vec<Effect> {
    match job(form) {
        Ok(job) => {
            form.status = FormStatus::Testing;
            vec![Effect::Storage(job)]
        }
        Err(reason) => {
            form.status = FormStatus::Failed(reason);
            Vec::new()
        }
    }
}

fn job(form: &StoreForm) -> Result<StorageJob, String> {
    let text = |f: FormField| {
        Some(form.text(f).to_owned()).filter(|t| !t.is_empty() && form.fields().contains(&f))
    };
    let name = text(FormField::Name).ok_or("the store needs a name")?;
    if form.kind == StoreKind::Machine {
        let machine = text(FormField::Machine)
            .ok_or("the store needs a paired machine: a name from `termada machine list`")?;
        return Ok(StorageJob::Add {
            store: Box::new(StoreConfig::machine(name, machine)),
            key: None,
        });
    }
    let bucket = text(FormField::Bucket).ok_or("the store needs a bucket")?;
    let store = StoreConfig {
        name,
        kind: form.kind,
        bucket,
        machine: None,
        region: text(FormField::Region),
        endpoint: text(FormField::Endpoint),
        account: text(FormField::Account),
        prefix: "termada/".into(),
        profile: text(FormField::Profile),
    };
    let needs = match form.kind {
        StoreKind::S3 | StoreKind::B2 if store.region.is_none() => Some("a region"),
        StoreKind::R2 if store.account.is_none() => Some("the Cloudflare account ID"),
        StoreKind::Other if store.endpoint.is_none() => Some("an endpoint"),
        _ => None,
    };
    if let Some(what) = needs {
        return Err(format!("the {} store needs {what}", form.kind.name()));
    }
    let key = match (text(FormField::KeyId), text(FormField::Secret)) {
        (Some(access_key_id), Some(secret_access_key)) => Some(Credentials {
            access_key_id,
            secret_access_key,
            session_token: None,
        }),
        _ if store.profile.is_some() => None,
        _ => return Err("an access key ID and its secret are both needed".into()),
    };
    Ok(StorageJob::Add {
        store: Box::new(store),
        key,
    })
}

/// Shows how a storage job came out: a passed add closes the form and
/// reads the config again; a failed one keeps the form with the reason.
pub fn storage_done(view: &mut ClientView, done: StorageDone) -> Vec<Effect> {
    match done {
        StorageDone::Added { name, outcome } => match outcome {
            Ok(()) => {
                if matches!(view.overlay, Some(Overlay::StoreForm(_))) {
                    open(view);
                }
                view.tell(format!("added store {name}: the probe passed"));
                vec![Effect::ConfigChanged]
            }
            Err(reason) => {
                match &mut view.overlay {
                    Some(Overlay::StoreForm(form)) => form.status = FormStatus::Failed(reason),
                    _ => view.message = Some(reason),
                }
                Vec::new()
            }
        },
        StorageDone::Probed { name, outcome } => {
            match outcome {
                Ok(()) => view.tell(format!(
                    "{name}: the probe passed (write, read, list, delete)"
                )),
                Err(reason) => view.message = Some(reason),
            }
            Vec::new()
        }
        StorageDone::Removed { name, outcome } => match outcome {
            Ok(()) => {
                view.tell(format!("removed store {name}"));
                vec![Effect::ConfigChanged]
            }
            Err(reason) => {
                view.message = Some(reason);
                Vec::new()
            }
        },
    }
}
