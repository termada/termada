//! Names the build for `termada --version` and the daemon's hello:
//! `TERMADA_BUILD` when set (a build from an archive has no git), else the
//! short commit, else `unknown`; and `TERMADA_BUILT`, when it was made:
//! that variable when set, else the commit's time in Unix seconds, else
//! empty.

use std::path::Path;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=TERMADA_BUILD");
    let build = std::env::var("TERMADA_BUILD")
        .ok()
        .filter(|b| !b.is_empty())
        .or_else(commit)
        .unwrap_or_else(|| "unknown".to_owned());
    println!("cargo:rustc-env=TERMADA_BUILD={build}");
    println!("cargo:rerun-if-env-changed=TERMADA_BUILT");
    let built = std::env::var("TERMADA_BUILT")
        .ok()
        .filter(|b| !b.is_empty())
        .or_else(|| git(&["log", "-1", "--format=%ct", "HEAD"]))
        .unwrap_or_default();
    println!("cargo:rustc-env=TERMADA_BUILT={built}");
}

/// The short commit, watching the files that change when HEAD moves so a
/// new commit names a new build.
fn commit() -> Option<String> {
    let head = git(&["rev-parse", "--path-format=absolute", "--git-path", "HEAD"]);
    let common = git(&["rev-parse", "--path-format=absolute", "--git-common-dir"]);
    let branch = git(&["symbolic-ref", "-q", "HEAD"]);
    let watched = [
        head,
        common.as_ref().map(|c| format!("{c}/packed-refs")),
        common.zip(branch).map(|(c, b)| format!("{c}/{b}")),
    ];
    // A file that does not exist would run this script on every build.
    for file in watched
        .into_iter()
        .flatten()
        .filter(|f| Path::new(f).is_file())
    {
        println!("cargo:rerun-if-changed={file}");
    }
    git(&["rev-parse", "--short=7", "HEAD"])
}

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    let text = String::from_utf8(out.stdout).ok()?.trim().to_owned();
    (out.status.success() && !text.is_empty()).then_some(text)
}
