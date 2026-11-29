//! Views from the command line: the shell line that returns a restored
//! terminal window to its view, and `termada restore`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command as Process;

use common::{ok, termada};

/// A stand-in `termada` in `dir` that writes its folder and arguments to
/// the file `$RECORD`.
fn recorder(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join("termada");
    std::fs::write(&path, "#!/bin/sh\necho \"$PWD $*\" >> \"$RECORD\"\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn a_bash_started_in_a_view_folder_shows_that_view() {
    shell_returns_to_its_view("bash", &["--noprofile", "--norc", "-c"]);
}

#[test]
fn a_zsh_started_in_a_view_folder_shows_that_view() {
    if Process::new("zsh").arg("-fc").arg("true").status().is_err() {
        return;
    }
    shell_returns_to_its_view("zsh", &["-f", "-c"]);
}

fn shell_returns_to_its_view(shell: &str, flags: &[&str]) {
    // The home reached through a link, as macOS's `/tmp` is: a shell
    // started in a view's folder knows it by its real path.
    let base = common::home();
    let real = base.path().join("real");
    std::fs::create_dir_all(&real).unwrap();
    let home = base.path().join("link");
    std::os::unix::fs::symlink(&real, &home).unwrap();
    let snippet = home.join("init.sh");
    std::fs::write(&snippet, ok(termada(&home, &["shell-init", shell]))).unwrap();
    let view = home.join("state/views/abcd2345");
    std::fs::create_dir_all(&view).unwrap();
    let bin = home.join("fakebin");
    recorder(&bin);
    let record = home.join("record");
    let shell_in = |dir: &Path| {
        let status = Process::new(shell)
            .args(flags)
            .args([". \"$1\"", "_"])
            .arg(&snippet)
            .current_dir(dir)
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .env("HOME", &home)
            .env("RECORD", &record)
            .status()
            .unwrap();
        assert!(status.success());
    };

    // Elsewhere the line does nothing.
    shell_in(&home);
    assert!(!record.exists());
    shell_in(&view);
    let said = std::fs::read_to_string(&record).unwrap();
    assert_eq!(
        said.trim(),
        format!("{} attach --view abcd2345", home.display())
    );
}

/// A view folder under `home` as a client leaves it.
fn view(home: &Path, id: &str, showing: bool) -> std::path::PathBuf {
    let dir = home.join("state/views").join(id);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("view.toml"),
        "machine = \"local\"\nlabel = \"w\"\nshown_ms = 1\n",
    )
    .unwrap();
    if showing {
        std::fs::write(dir.join("showing"), "").unwrap();
    }
    dir
}

#[test]
fn restore_reopens_the_windows_that_were_showing() {
    let home = common::home();
    let bin = home.path().join("fakebin");
    recorder(&bin);
    std::fs::write(
        home.path().join("config.toml"),
        format!(
            "[client]\nterminal_command = [\"{}\"]\n",
            bin.join("termada").display()
        ),
    )
    .unwrap();
    view(home.path(), "aaaa1111", true);
    view(home.path(), "bbbb2222", false);
    // Showing in a window that is still open.
    let held = view(home.path(), "cccc3333", true);
    let lock = std::fs::File::create(held.join("lock")).unwrap();
    lock.try_lock().unwrap();

    let record = home.path().join("record");
    let out = ok(common::termada_process(home.path(), &["restore"])
        .env("RECORD", &record)
        .output()
        .unwrap());
    assert!(out.contains("1 window"), "{out}");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !record.exists() {
        assert!(std::time::Instant::now() < deadline, "no window opened");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    std::thread::sleep(std::time::Duration::from_millis(300));
    let opened = std::fs::read_to_string(&record).unwrap();
    let lines: Vec<&str> = opened.lines().collect();
    assert_eq!(lines.len(), 1, "{opened}");
    assert!(lines[0].ends_with("attach --view aaaa1111"), "{opened}");
}
