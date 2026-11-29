//! Maintainer tool for signing keys and the release feed.
//!
//! `cargo run -p termada-support --example sign -- new-key <file>` makes a key
//! (PKCS#8, owner-only, never overwritten) and prints its public half, for
//! `RELEASE_KEY` or `CATALOG_KEY`. Keep keys out of the repository.
//!
//! `... -- release <key-file> <version> <base-url> <archive>...` writes
//! `release.toml` beside the archives, naming each one at
//! `<base-url>/<file name>` with its SHA-256, and signs it into
//! `release.toml.sig`. It refuses a key that is not the one `RELEASE_KEY`
//! names, so a feed Termada cannot check is never published.

use std::error::Error;
use std::io::Write;
use std::path::{Path, PathBuf};

use termada_support::sign::release::{Asset, FEED, RELEASE_KEY, Release, TARGETS, archive_name};
use termada_support::sign::{new_key as make_key, public_key, sha256_hex, sign};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [cmd, file] if cmd == "new-key" => new_key(Path::new(file)),
        [cmd, key, version, base, archives @ ..] if cmd == "release" && !archives.is_empty() => {
            release(Path::new(key), version, base, archives)
        }
        _ => Err(
            "usage: sign new-key <file> | sign release <key-file> <version> <base-url> <archive>..."
                .into(),
        ),
    }
}

fn new_key(file: &Path) -> Result<(), Box<dyn Error>> {
    let (pkcs8, public) = make_key()?;
    termada_support::fs::private_file(std::fs::OpenOptions::new().write(true).create_new(true))
        .open(file)?
        .write_all(&pkcs8)?;
    println!("{public}");
    Ok(())
}

fn release(
    key: &Path,
    version: &str,
    base: &str,
    archives: &[String],
) -> Result<(), Box<dyn Error>> {
    let pkcs8 = std::fs::read(key)?;
    if public_key(&pkcs8)? != RELEASE_KEY {
        return Err(
            "this key is not the one RELEASE_KEY names; Termada could not check the feed".into(),
        );
    }
    let folder = |p: &Path| p.parent().map(Path::to_path_buf).unwrap_or_default();
    let paths: Vec<PathBuf> = archives.iter().map(PathBuf::from).collect();
    let out = folder(&paths[0]);
    let assets = paths
        .iter()
        .map(|path| {
            if folder(path) != out {
                return Err(format!("{} is not in {}", path.display(), out.display()));
            }
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let target = TARGETS
                .into_iter()
                .find(|t| archive_name(t) == name)
                .ok_or_else(|| format!("{name} is not named termada-<target>.tar.gz"))?;
            let bytes = std::fs::read(path).map_err(|e| format!("cannot read {name}: {e}"))?;
            Ok(Asset {
                target: target.to_owned(),
                url: format!("{}/{name}", base.trim_end_matches('/')),
                sha256: sha256_hex(&bytes),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let feed = Release {
        version: version.parse()?,
        assets,
    }
    .to_toml()?;
    let signature = sign(&pkcs8, feed.as_bytes())?;
    Release::verify(feed.as_bytes(), &signature, &RELEASE_KEY.parse()?)?;
    std::fs::write(out.join(FEED), &feed)?;
    std::fs::write(out.join(format!("{FEED}.sig")), format!("{signature}\n"))?;
    println!("signed {FEED} for {version} with {} archives", paths.len());
    Ok(())
}
