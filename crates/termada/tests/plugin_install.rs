//! `termada plugin install` through the real binary and a real daemon.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{Daemon, git, termada};

/// Regression: a `--ref` starting with a dash reached `git fetch` as an
/// option, and `--upload-pack=<command>` ran the command.
#[test]
fn a_ref_cannot_pass_git_an_option() {
    let d = Daemon::start();
    let home = d.path();
    let repo = home.join("plugin");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "one"]);
    let ran = home.join("ran");
    let reference = format!(
        "--ref=--upload-pack=touch {}; git-upload-pack",
        ran.display()
    );
    let out = termada(
        home,
        &[
            "plugin",
            "install",
            repo.to_str().unwrap(),
            &reference,
            "--yes",
        ],
    );
    assert!(!out.status.success(), "{out:?}");
    assert!(!ran.exists(), "git ran the ref as a command");
}
