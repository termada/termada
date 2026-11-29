//! Maintainer tool for the signed manifest catalog.
//!
//! `cargo run -p termada-agents --example catalog -- sign <key-file>` writes
//! `manifests/index.toml` from the bundled manifests and signs it into
//! `manifests/index.toml.sig`. A key comes from
//! `cargo run -p termada-support --example sign -- new-key <file>`; keep it out
//! of the repository.

use std::error::Error;
use std::path::{Path, PathBuf};

use termada_agents::catalog::index;
use termada_agents::detect::{all_agents, manifest_source};
use termada_support::sign::{public_key, sign as sign_bytes};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [cmd, file] if cmd == "sign" => sign(Path::new(file)),
        _ => Err("usage: catalog sign <key-file>".into()),
    }
}

fn sign(file: &Path) -> Result<(), Box<dyn Error>> {
    let pkcs8 = std::fs::read(file)?;
    let files: Vec<_> = all_agents().map(|a| (a, manifest_source(a))).collect();
    let text = index(&files)?;
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("manifests");
    std::fs::write(dir.join("index.toml"), &text)?;
    std::fs::write(
        dir.join("index.toml.sig"),
        format!("{}\n", sign_bytes(&pkcs8, text.as_bytes())?),
    )?;
    println!(
        "signed {} manifests with {}",
        files.len(),
        public_key(&pkcs8)?
    );
    Ok(())
}
