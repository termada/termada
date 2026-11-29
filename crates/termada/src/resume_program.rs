//! `termada resume-program`: what a pane runs after a restart to start its
//! program again with the command the program reported (OSC 7577).

use std::io::Write;
use std::path::Path;

use anyhow::{Context, anyhow};
use termada_core::program_resume::{self, Record};

/// Reads the command from `file` and deletes it, reports the command again
/// for this process, then becomes the program. The program is found on
/// `PATH` by name, as no shell function or builtin can stand in for it.
pub(crate) fn run(file: &Path) -> anyhow::Result<()> {
    let record: Record = program_resume::read(file)
        .ok_or_else(|| anyhow!("there is no program to resume in {}", file.display()))?;
    std::fs::remove_file(file).with_context(|| format!("cannot delete {}", file.display()))?;
    let (program, args) = record
        .argv
        .split_first()
        .ok_or_else(|| anyhow!("the program to resume has no command"))?;
    if let Some(cwd) = &record.cwd {
        std::env::set_current_dir(cwd).with_context(|| {
            format!(
                "{program} is not resumed: its folder {} is gone",
                cwd.display()
            )
        })?;
    }
    if let Ok(token) = std::env::var(program_resume::TOKEN_VAR) {
        let mine = Record {
            pid: std::process::id(),
            ..record.clone()
        };
        let mut out = std::io::stdout();
        out.write_all(program_resume::report(&mine, &token, program_resume::now_s()).as_bytes())?;
        out.flush()?;
    }
    let mut command = std::process::Command::new(program);
    command.args(args);
    let failed = termada_support::process::replace(&mut command);
    Err(anyhow!("cannot resume {program}: {failed}"))
}
