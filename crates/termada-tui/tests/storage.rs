//! The Archive storage screen: stores listed from the config, a form that
//! adds one after its probe passes, and removal after a question, with no
//! daemon and no store.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{render, view_at};
use ratatui::layout::Rect;
use termada_archive::store::Credentials;
use termada_config::{StoreConfig, StoreKind};
use termada_proto::{InputEvent, KeyCode, KeyInput, Mods};
use termada_tui::control::{self, Effect, StorageDone, StorageJob};
use termada_tui::view::{ClientView, FormField, FormStatus, Overlay, Prompt};

const AREA: Rect = Rect {
    x: 0,
    y: 0,
    width: 140,
    height: 40,
};

fn press(view: &mut ClientView, code: KeyCode) -> Vec<Effect> {
    control::key(view, AREA, KeyInput::press(code))
}

fn typed(view: &mut ClientView, text: &str) {
    for c in text.chars() {
        press(view, KeyCode::Char(c));
    }
}

fn store(name: &str) -> StoreConfig {
    StoreConfig {
        name: name.into(),
        kind: StoreKind::R2,
        bucket: "agents".into(),
        machine: None,
        region: None,
        endpoint: None,
        account: Some("acc".into()),
        prefix: "termada/".into(),
        profile: None,
    }
}

/// Settings' Archive storage row, chosen.
fn storage(view: &mut ClientView) {
    let area = termada_tui::settings::areas()
        .iter()
        .position(|a| *a == termada_tui::settings::Area::File)
        .unwrap();
    view.overlay = Some(Overlay::Settings(Box::new(
        termada_tui::view::SettingsPage {
            area,
            on_rows: true,
            cursor: 2,
            ..Default::default()
        },
    )));
    assert_eq!(press(view, KeyCode::Enter), vec![]);
}

/// The add form for an R2 store called `box`, filled in up to the secret.
fn filled_form(view: &mut ClientView) {
    storage(view);
    press(view, KeyCode::Char('a'));
    typed(view, "box");
    press(view, KeyCode::Tab);
    // s3, b2, r2
    press(view, KeyCode::Right);
    press(view, KeyCode::Right);
    press(view, KeyCode::Tab);
    typed(view, "agents");
    press(view, KeyCode::Tab);
    typed(view, "acc");
    press(view, KeyCode::Tab);
    typed(view, "KEYID");
    press(view, KeyCode::Tab);
    typed(view, "hunter2-secret");
}

#[test]
fn settings_a_opens_archive_storage() {
    let mut view = view_at(140);
    view.config.config.archive.stores = vec![store("box")];
    storage(&mut view);
    assert!(matches!(view.overlay, Some(Overlay::Storage { cursor: 0 })));
    let shown = render(&view, 140, 40);
    assert!(shown.contains("Archive storage"), "{shown}");
    assert!(shown.contains("box"), "{shown}");
    assert!(shown.contains("agents"), "{shown}");
    assert!(shown.contains("a add"), "{shown}");
}

#[test]
fn the_form_cycles_kinds_and_hides_the_secret() {
    let mut view = view_at(140);
    filled_form(&mut view);
    let Some(Overlay::StoreForm(form)) = &view.overlay else {
        panic!("the form expected, got {:?}", view.overlay);
    };
    assert_eq!(form.kind, StoreKind::R2);
    let shown = render(&view, 140, 40);
    assert!(shown.contains("account"), "{shown}");
    assert!(!shown.contains("hunter2"), "{shown}");
    assert!(shown.contains("••••"), "{shown}");
    press(&mut view, KeyCode::BackTab);
    press(&mut view, KeyCode::BackTab);
    press(&mut view, KeyCode::BackTab);
    press(&mut view, KeyCode::BackTab);
    press(&mut view, KeyCode::Right);
    let Some(Overlay::StoreForm(form)) = &view.overlay else {
        panic!("the form expected");
    };
    assert_eq!(form.kind, StoreKind::Other);
    assert!(render(&view, 140, 40).contains("endpoint"));
}

#[test]
fn submitting_the_form_runs_a_storage_job() {
    let mut view = view_at(140);
    filled_form(&mut view);
    let effects = press(&mut view, KeyCode::Enter);
    assert_eq!(
        effects,
        vec![Effect::Storage(StorageJob::Add {
            store: Box::new(store("box")),
            key: Some(Credentials {
                access_key_id: "KEYID".into(),
                secret_access_key: "hunter2-secret".into(),
                session_token: None,
            }),
        })]
    );
    let Some(Overlay::StoreForm(form)) = &view.overlay else {
        panic!("the form stays while the store is tested");
    };
    assert_eq!(form.status, FormStatus::Testing);
    assert!(render(&view, 140, 40).contains("testing the store"));
}

#[test]
fn ctrl_s_submits_and_a_missing_bucket_is_refused_in_the_form() {
    let mut view = view_at(140);
    storage(&mut view);
    press(&mut view, KeyCode::Char('a'));
    typed(&mut view, "box");
    let effects = control::key(
        &mut view,
        AREA,
        KeyInput::new(KeyCode::Char('s'), Mods::CTRL),
    );
    assert_eq!(effects, vec![]);
    let Some(Overlay::StoreForm(form)) = &view.overlay else {
        panic!("the form expected");
    };
    let FormStatus::Failed(reason) = &form.status else {
        panic!("a refusal expected, got {:?}", form.status);
    };
    assert!(reason.contains("bucket"), "{reason}");
}

#[test]
fn a_failed_add_keeps_the_form() {
    let mut view = view_at(140);
    filled_form(&mut view);
    press(&mut view, KeyCode::Enter);
    let effects = control::storage_done(
        &mut view,
        StorageDone::Added {
            name: "box".into(),
            outcome: Err("box: access denied: the key may not write".into()),
        },
    );
    assert_eq!(effects, vec![]);
    let Some(Overlay::StoreForm(form)) = &view.overlay else {
        panic!("the form stays after a failed add");
    };
    assert!(matches!(&form.status, FormStatus::Failed(r) if r.contains("access denied")));
    assert_eq!(form.text(FormField::Name), "box");
    assert!(render(&view, 140, 40).contains("access denied"));
}

#[test]
fn a_passed_add_closes_the_form() {
    let mut view = view_at(140);
    filled_form(&mut view);
    press(&mut view, KeyCode::Enter);
    let effects = control::storage_done(
        &mut view,
        StorageDone::Added {
            name: "box".into(),
            outcome: Ok(()),
        },
    );
    assert_eq!(effects, vec![Effect::ConfigChanged]);
    assert!(matches!(view.overlay, Some(Overlay::Storage { .. })));
    assert!(view.note.as_deref().unwrap().contains("added store box"));
}

#[test]
fn d_asks_before_removing() {
    let mut view = view_at(140);
    view.config.config.archive.stores = vec![store("box")];
    storage(&mut view);
    assert_eq!(
        press(&mut view, KeyCode::Char('p')),
        vec![Effect::Storage(StorageJob::Probe("box".into()))]
    );
    assert_eq!(press(&mut view, KeyCode::Char('d')), vec![]);
    let Some(Prompt::Confirm { question, .. }) = &view.prompt else {
        panic!("a question expected, got {:?}", view.prompt);
    };
    assert!(question.contains("box"), "{question}");
    assert_eq!(
        press(&mut view, KeyCode::Char('y')),
        vec![Effect::Storage(StorageJob::Remove("box".into()))]
    );
}

#[test]
fn a_paste_goes_into_the_form_not_the_pane() {
    let mut view = view_at(140);
    filled_form(&mut view);
    let effects = control::paste(&mut view, "pasted-part\n".into());
    assert_eq!(effects, vec![]);
    let Some(Overlay::StoreForm(form)) = &view.overlay else {
        panic!("the form expected");
    };
    assert_eq!(form.text(FormField::Secret), "hunter2-secretpasted-part");
    assert!(!render(&view, 140, 40).contains("pasted-part"));

    view.overlay = None;
    assert_eq!(
        control::paste(&mut view, "ls\n".into()),
        vec![Effect::Forward(InputEvent::Paste("ls\n".into()))]
    );
}
