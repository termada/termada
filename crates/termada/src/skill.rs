//! `termada skill`: install, inspect, or remove the bundled Termada agent
//! skill package (`SKILL.md` + `references/`).

use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use clap::Subcommand;

/// Bundled agent skill files (identical to `skills/termada/` in the repo).
const FILES: &[(&str, &str)] = &[
    ("SKILL.md", include_str!("../../../skills/termada/SKILL.md")),
    (
        "references/mcp-orchestration.md",
        include_str!("../../../skills/termada/references/mcp-orchestration.md"),
    ),
    (
        "references/cli-api-events.md",
        include_str!("../../../skills/termada/references/cli-api-events.md"),
    ),
    (
        "references/customize-and-plugins.md",
        include_str!("../../../skills/termada/references/customize-and-plugins.md"),
    ),
];

/// Manage the bundled Termada agent skill package.
#[derive(Debug, Subcommand)]
pub enum SkillCmd {
    /// Install the Termada agent skill (`SKILL.md` and references).
    Install {
        /// Target skills root directory (default: `~/.agents/skills`, plus `~/.claude/skills` when present).
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Print where files would be written without writing them.
        #[arg(long)]
        dry_run: bool,
    },
    /// Remove the installed Termada agent skill.
    Uninstall {
        /// Target skills root directory (default: `~/.agents/skills`, plus `~/.claude/skills` when present).
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// Print the bundled `SKILL.md` to stdout.
    Show,
}

pub fn run(cmd: SkillCmd) -> anyhow::Result<()> {
    match cmd {
        SkillCmd::Show => {
            print!("{}", FILES[0].1);
            Ok(())
        }
        SkillCmd::Install { dir, dry_run } => {
            let roots = target_roots(dir)?;
            for root in roots {
                let dest = root.join("termada");
                if dry_run {
                    println!("would install Termada skill into {}", dest.display());
                    continue;
                }
                install_into(&dest)?;
                println!("installed Termada skill into {}", dest.display());
            }
            Ok(())
        }
        SkillCmd::Uninstall { dir } => {
            let roots = target_roots(dir)?;
            let mut removed = 0usize;
            for root in roots {
                let dest = root.join("termada");
                if dest.exists() {
                    std::fs::remove_dir_all(&dest)
                        .with_context(|| format!("cannot remove {}", dest.display()))?;
                    println!("removed {}", dest.display());
                    removed += 1;
                }
            }
            if removed == 0 {
                println!("Termada skill was not installed");
            }
            Ok(())
        }
    }
}

fn target_roots(override_dir: Option<PathBuf>) -> anyhow::Result<Vec<PathBuf>> {
    if let Some(dir) = override_dir {
        return Ok(vec![dir]);
    }
    let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) else {
        bail!("HOME is not set; pass --dir to choose where to install the skill");
    };
    let home = PathBuf::from(home);
    let primary = home.join(".agents/skills");
    let mut roots = vec![primary.clone()];
    let claude = home.join(".claude/skills");
    // Only write a second copy into `~/.claude/skills` when `~/.claude` exists
    // and `~/.claude/skills` is not already symlinked to `~/.agents/skills`.
    if home.join(".claude").is_dir() && !same_target(&claude, &primary) {
        roots.push(claude);
    }
    Ok(roots)
}

fn same_target(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

fn install_into(dest: &Path) -> anyhow::Result<()> {
    for (rel, body) in FILES {
        let path = dest.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("cannot create {}", parent.display()))?;
        }
        termada_support::fs::write(&path, body.as_bytes(), 0o644)
            .with_context(|| format!("cannot write {}", path.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn install_and_uninstall_roundtrip_writes_all_skill_files() {
        let tmp = tempfile::tempdir().unwrap();
        run(SkillCmd::Install {
            dir: Some(tmp.path().to_path_buf()),
            dry_run: true,
        })
        .unwrap();
        assert!(!tmp.path().join("termada/SKILL.md").exists());

        run(SkillCmd::Install {
            dir: Some(tmp.path().to_path_buf()),
            dry_run: false,
        })
        .unwrap();
        for (rel, expected) in FILES {
            let got = std::fs::read_to_string(tmp.path().join("termada").join(rel)).unwrap();
            assert_eq!(got, *expected);
        }

        run(SkillCmd::Uninstall {
            dir: Some(tmp.path().to_path_buf()),
        })
        .unwrap();
        assert!(!tmp.path().join("termada").exists());
    }
}
