//! The bundle format: one file per session, a tar stream compressed
//! with zstd and encrypted with age. `manifest.json` comes first and
//! lists every other entry with its size and SHA-256.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Component, Path, PathBuf};

use age::x25519::{Identity, Recipient};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use termada_support::sign::sha256_hex;

use crate::ArchiveError;

/// The bundle format version this code writes and reads.
pub const BUNDLE_VERSION: u32 = 1;

/// The first entry of every bundle.
const MANIFEST: &str = "manifest.json";
/// zstd's level: fast, and well past the gain of higher levels on text.
const ZSTD_LEVEL: i32 = 3;

/// What a bundle holds, with a checksum for every file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// [`BUNDLE_VERSION`] when it was written.
    pub version: u32,
    /// The Termada that wrote it.
    pub termada_version: String,
    /// When it was written (Unix milliseconds).
    pub created_ms: i64,
    /// The agent kind, such as `claude`.
    pub agent: Option<String>,
    /// The agent's own session ID.
    pub agent_session_id: Option<String>,
    /// The project folder the session worked in.
    pub project: PathBuf,
    /// Termada's session record.
    pub session: serde_json::Value,
    /// Every other entry, in bundle order.
    pub files: Vec<ManifestFile>,
}

/// One file in a bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestFile {
    /// Its path inside the bundle.
    pub path: PathBuf,
    /// Where it came from, for the agent's files that unarchive puts back.
    pub original: Option<PathBuf>,
    /// SHA-256 of its bytes, in lowercase hex.
    pub sha256: String,
    /// Its length in bytes.
    pub size: u64,
}

/// What goes into a bundle.
#[derive(Debug, Clone)]
pub struct BundleInput {
    /// The agent kind.
    pub agent: Option<String>,
    /// The agent's own session ID.
    pub agent_session_id: Option<String>,
    /// The project folder.
    pub project: PathBuf,
    /// Termada's session record.
    pub session: serde_json::Value,
    /// When the bundle is made (Unix milliseconds).
    pub created_ms: i64,
    /// The folder the agent's files are stored relative to.
    pub agent_root: PathBuf,
    /// The agent's transcript files, absolute, all under `agent_root`.
    pub agent_files: Vec<PathBuf>,
    /// Termada's records for the session, as CBOR.
    pub records: Vec<u8>,
    /// A git bundle of the session's checkpoints, when it has any.
    pub checkpoints: Option<PathBuf>,
    /// The readable transcript.
    pub transcript: String,
}

/// Where one entry's bytes come from.
enum Source<'a> {
    File(&'a Path),
    Bytes(&'a [u8]),
}

/// Writes the bundle for `input`, encrypted to `identity`'s public key, at
/// `out`, then reads it back and checks every entry against the manifest.
/// A bundle that does not check out is removed.
pub fn write(
    input: &BundleInput,
    identity: &Identity,
    out: &Path,
) -> Result<Manifest, ArchiveError> {
    let mut entries: Vec<(ManifestFile, Source<'_>)> = Vec::new();
    for file in &input.agent_files {
        let rel = file
            .strip_prefix(&input.agent_root)
            .ok()
            .filter(|r| is_inside(r))
            .ok_or_else(|| {
                ArchiveError::Refused(format!(
                    "{} is outside the agent's folder {}",
                    file.display(),
                    input.agent_root.display()
                ))
            })?;
        entries.push(from_file(archive_path(rel), Some(file), file)?);
    }
    entries.push(from_bytes("termada/records.cbor", &input.records));
    if let Some(path) = &input.checkpoints {
        entries.push(from_file(
            PathBuf::from("termada/checkpoints.bundle"),
            None,
            path,
        )?);
    }
    entries.push(from_bytes("transcript.md", input.transcript.as_bytes()));
    let manifest = Manifest {
        version: BUNDLE_VERSION,
        termada_version: env!("CARGO_PKG_VERSION").to_owned(),
        created_ms: input.created_ms,
        agent: input.agent.clone(),
        agent_session_id: input.agent_session_id.clone(),
        project: input.project.clone(),
        session: input.session.clone(),
        files: entries.iter().map(|(m, _)| m.clone()).collect(),
    };
    let partial = partial_path(out);
    let written = stream(
        &manifest,
        &entries,
        &identity.to_public(),
        &partial,
        input.created_ms,
    )
    .and_then(|()| {
        let back = check(&partial, identity, |_, _| Ok(()))?;
        if back == manifest {
            Ok(())
        } else {
            Err(damaged(
                &partial,
                "its manifest did not read back as written",
            ))
        }
    })
    .and_then(|()| std::fs::rename(&partial, out).map_err(ArchiveError::io(out)));
    if let Err(e) = written {
        let _ = std::fs::remove_file(&partial);
        return Err(e);
    }
    Ok(manifest)
}

/// An entry read from `file`: hashed now, up to its length now, which is
/// all the bundle will hold of it.
fn from_file<'a>(
    path: PathBuf,
    original: Option<&Path>,
    file: &'a Path,
) -> Result<(ManifestFile, Source<'a>), ArchiveError> {
    let (sha256, size) = hash_file(file)?;
    Ok((
        ManifestFile {
            path,
            original: original.map(Path::to_path_buf),
            sha256,
            size,
        },
        Source::File(file),
    ))
}

fn from_bytes<'a>(path: &str, data: &'a [u8]) -> (ManifestFile, Source<'a>) {
    (
        ManifestFile {
            path: PathBuf::from(path),
            original: None,
            sha256: sha256_hex(data),
            size: data.len() as u64,
        },
        Source::Bytes(data),
    )
}

/// `<out>.partial`, where a bundle is built before it is renamed into
/// place.
fn partial_path(out: &Path) -> PathBuf {
    let mut name = out.as_os_str().to_owned();
    name.push(".partial");
    PathBuf::from(name)
}

/// Writes the tar, zstd, and age layers to `path`.
fn stream(
    manifest: &Manifest,
    entries: &[(ManifestFile, Source<'_>)],
    recipient: &Recipient,
    path: &Path,
    created_ms: i64,
) -> Result<(), ArchiveError> {
    let json = serde_json::to_vec_pretty(manifest)
        .map_err(|e| ArchiveError::Refused(format!("cannot write the manifest: {e}")))?;
    let encryptor =
        age::Encryptor::with_recipients(std::iter::once(recipient as &dyn age::Recipient))
            .map_err(|e| {
                ArchiveError::Refused(format!("cannot encrypt to the archive key: {e}"))
            })?;
    let mtime = u64::try_from(created_ms / 1000).unwrap_or(0);
    let layers = || -> std::io::Result<()> {
        let file = File::create(path)?;
        let encrypted = encryptor.wrap_output(BufWriter::new(file))?;
        let mut tar = tar::Builder::new(zstd::Encoder::new(encrypted, ZSTD_LEVEL)?);
        append(
            &mut tar,
            Path::new(MANIFEST),
            json.len() as u64,
            mtime,
            json.as_slice(),
        )?;
        for (entry, source) in entries {
            match source {
                Source::Bytes(data) => append(&mut tar, &entry.path, entry.size, mtime, *data)?,
                Source::File(file) => {
                    let reader = File::open(file)?.take(entry.size);
                    append(&mut tar, &entry.path, entry.size, mtime, reader)?;
                }
            }
        }
        let mut buffered = tar.into_inner()?.finish()?.finish()?;
        buffered.flush()?;
        buffered
            .into_inner()
            .map_err(std::io::IntoInnerError::into_error)?
            .sync_all()
    };
    layers().map_err(ArchiveError::io(path))
}

/// Appends one regular file entry of `size` bytes from `data`.
fn append<W: Write>(
    tar: &mut tar::Builder<W>,
    path: &Path,
    size: u64,
    mtime: u64,
    data: impl Read,
) -> std::io::Result<()> {
    let mut header = tar::Header::new_gnu();
    header.set_size(size);
    header.set_mode(0o600);
    header.set_mtime(mtime);
    header.set_entry_type(tar::EntryType::Regular);
    tar.append_data(&mut header, path, data)
}

/// The manifest of `bundle`, read from its first entry alone.
pub fn read_manifest(bundle: &Path, identity: &Identity) -> Result<Manifest, ArchiveError> {
    let mut archive = open(bundle, identity)?;
    let mut entries = archive.entries().map_err(|e| damaged(bundle, e))?;
    first_manifest(bundle, &mut entries)
}

/// Unpacks `bundle` into `dest`, which must be empty or absent, checking
/// every file against the manifest. On any failure `dest` is left as it
/// was.
pub fn unpack(bundle: &Path, identity: &Identity, dest: &Path) -> Result<Manifest, ArchiveError> {
    let empty = match std::fs::read_dir(dest) {
        Ok(mut items) => items.next().is_none(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
        Err(e) => return Err(ArchiveError::io(dest)(e)),
    };
    if !empty {
        return Err(ArchiveError::Refused(format!(
            "{} is not empty: unpack into an empty or new folder",
            dest.display()
        )));
    }
    let staging = staging_folder(dest)?;
    let result = check(bundle, identity, |entry, data| {
        let target = staging.join(&entry.path);
        if let Some(dir) = target.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut file = File::create(&target)?;
        std::io::copy(data, &mut file)?;
        file.sync_all()
    })
    .and_then(|manifest| {
        let json = serde_json::to_vec_pretty(&manifest)
            .map_err(|e| ArchiveError::Refused(format!("cannot write the manifest: {e}")))?;
        std::fs::write(staging.join(MANIFEST), json).map_err(ArchiveError::io(&staging))?;
        if dest.exists() {
            std::fs::remove_dir(dest).map_err(ArchiveError::io(dest))?;
        }
        std::fs::rename(&staging, dest).map_err(ArchiveError::io(dest))?;
        Ok(manifest)
    });
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    result
}

/// A new, empty folder beside `dest` to unpack into before renaming it
/// into place. Its name is unique to this process and attempt, so no
/// existing folder is ever used or removed.
fn staging_folder(dest: &Path) -> Result<PathBuf, ArchiveError> {
    if let Some(parent) = dest.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(ArchiveError::io(parent))?;
    }
    let name = dest
        .file_name()
        .map_or_else(|| "unpack".into(), |n| n.to_string_lossy().into_owned());
    let mut attempt = 0u32;
    loop {
        let staging =
            dest.with_file_name(format!(".{name}.partial-{}-{attempt}", std::process::id()));
        match std::fs::create_dir(&staging) {
            Ok(()) => return Ok(staging),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && attempt < 100 => {
                attempt += 1
            }
            Err(e) => return Err(ArchiveError::io(&staging)(e)),
        }
    }
}

/// The agent's files in `manifest` whose source no longer matches what the
/// bundle holds: changed, grown, or gone.
pub fn changed_sources(manifest: &Manifest) -> Vec<PathBuf> {
    manifest
        .files
        .iter()
        .filter_map(|f| {
            let original = f.original.as_ref()?;
            let same =
                hash_whole(original).is_ok_and(|(sha, size)| sha == f.sha256 && size == f.size);
            (!same).then(|| original.clone())
        })
        .collect()
}

/// The age-decrypted, zstd-decompressed tar of `bundle`.
fn open(bundle: &Path, identity: &Identity) -> Result<tar::Archive<Box<dyn Read>>, ArchiveError> {
    let file = File::open(bundle).map_err(ArchiveError::io(bundle))?;
    let decryptor =
        age::Decryptor::new_buffered(BufReader::new(file)).map_err(|e| damaged(bundle, e))?;
    let plain = decryptor
        .decrypt(std::iter::once(identity as &dyn age::Identity))
        .map_err(|e| match e {
            age::DecryptError::NoMatchingKeys => ArchiveError::WrongKey(bundle.to_path_buf()),
            other => damaged(bundle, other),
        })?;
    let decompressed = zstd::Decoder::new(plain).map_err(|e| damaged(bundle, e))?;
    Ok(tar::Archive::new(Box::new(decompressed)))
}

/// Reads every entry of `bundle`, handing each file to `sink` as it
/// streams, and checks paths, sizes, and checksums against the manifest.
fn check(
    bundle: &Path,
    identity: &Identity,
    mut sink: impl FnMut(&ManifestFile, &mut dyn Read) -> std::io::Result<()>,
) -> Result<Manifest, ArchiveError> {
    let mut archive = open(bundle, identity)?;
    let mut entries = archive.entries().map_err(|e| damaged(bundle, e))?;
    let manifest = first_manifest(bundle, &mut entries)?;
    let mut expected: BTreeMap<&Path, &ManifestFile> = manifest
        .files
        .iter()
        .map(|f| (f.path.as_path(), f))
        .collect();
    for entry in entries {
        let entry = entry.map_err(|e| damaged(bundle, e))?;
        let path = entry.path().map_err(|e| damaged(bundle, e))?.into_owned();
        if !is_inside(&path) {
            return Err(ArchiveError::Refused(format!(
                "the bundle {} names a file outside its folder: {}",
                bundle.display(),
                path.display()
            )));
        }
        if entry.header().entry_type() != tar::EntryType::Regular {
            return Err(damaged(
                bundle,
                format!("{} is not a regular file", path.display()),
            ));
        }
        let Some(listed) = expected.remove(path.as_path()) else {
            return Err(damaged(
                bundle,
                format!("{} is not in its manifest", path.display()),
            ));
        };
        let mut hashing = Hashing::new(entry);
        sink(listed, &mut hashing).map_err(|e| damaged(bundle, e))?;
        std::io::copy(&mut hashing, &mut std::io::sink()).map_err(|e| damaged(bundle, e))?;
        let (sha256, size) = hashing.finish();
        if sha256 != listed.sha256 || size != listed.size {
            return Err(damaged(
                bundle,
                format!("{} does not match its checksum", path.display()),
            ));
        }
    }
    if let Some(missing) = expected.keys().next() {
        return Err(damaged(bundle, format!("{} is missing", missing.display())));
    }
    Ok(manifest)
}

/// The first entry, which must be the manifest of a version this code
/// reads.
fn first_manifest<R: Read>(
    bundle: &Path,
    entries: &mut tar::Entries<'_, R>,
) -> Result<Manifest, ArchiveError> {
    let mut first = entries
        .next()
        .ok_or_else(|| damaged(bundle, "it is empty"))?
        .map_err(|e| damaged(bundle, e))?;
    if first.path().map_err(|e| damaged(bundle, e))?.as_ref() != Path::new(MANIFEST) {
        return Err(damaged(bundle, "its first entry is not the manifest"));
    }
    let mut json = Vec::new();
    first
        .read_to_end(&mut json)
        .map_err(|e| damaged(bundle, e))?;
    let manifest: Manifest = serde_json::from_slice(&json).map_err(|e| damaged(bundle, e))?;
    if manifest.version > BUNDLE_VERSION {
        return Err(ArchiveError::Refused(format!(
            "the bundle {} is format version {}; this Termada reads up to {BUNDLE_VERSION}: update Termada",
            bundle.display(),
            manifest.version
        )));
    }
    Ok(manifest)
}

/// True for a relative path with only plain names in it.
fn is_inside(path: &Path) -> bool {
    path.components().next().is_some()
        && path.components().all(|c| matches!(c, Component::Normal(_)))
}

fn damaged(bundle: &Path, why: impl std::fmt::Display) -> ArchiveError {
    ArchiveError::Damaged {
        bundle: bundle.to_path_buf(),
        why: why.to_string(),
    }
}

/// SHA-256 and length of the first `len` bytes of `file`, `len` being its
/// size when opened.
fn hash_file(file: &Path) -> Result<(String, u64), ArchiveError> {
    let opened = File::open(file).map_err(ArchiveError::io(file))?;
    let len = opened.metadata().map_err(ArchiveError::io(file))?.len();
    let mut hashing = Hashing::new(opened.take(len));
    std::io::copy(&mut hashing, &mut std::io::sink()).map_err(ArchiveError::io(file))?;
    let (sha, size) = hashing.finish();
    if size < len {
        return Err(ArchiveError::Refused(format!(
            "{} shrank while it was read: try again once the agent is idle",
            file.display()
        )));
    }
    Ok((sha, size))
}

/// SHA-256 (lowercase hex) and length of all of `file` as it is now.
pub fn sha256_file(file: &Path) -> Result<(String, u64), ArchiveError> {
    hash_whole(file).map_err(ArchiveError::io(file))
}

/// SHA-256 and length of all of `file` as it is now.
fn hash_whole(file: &Path) -> std::io::Result<(String, u64)> {
    let mut hashing = Hashing::new(File::open(file)?);
    std::io::copy(&mut hashing, &mut std::io::sink())?;
    Ok(hashing.finish())
}

/// A reader that hashes and counts what passes through it.
struct Hashing<R> {
    inner: R,
    hasher: Sha256,
    size: u64,
}

impl<R: Read> Hashing<R> {
    fn new(inner: R) -> Self {
        Self {
            inner,
            hasher: Sha256::new(),
            size: 0,
        }
    }

    fn finish(self) -> (String, u64) {
        (
            termada_support::sign::hex(&self.hasher.finalize()),
            self.size,
        )
    }
}

impl<R: Read> Read for Hashing<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.hasher.update(&buf[..n]);
        self.size += n as u64;
        Ok(n)
    }
}

/// Bundle paths always use `/`.
fn archive_path(rel: &Path) -> PathBuf {
    let parts: Vec<_> = rel
        .components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect();
    PathBuf::from(format!("agent/{}", parts.join("/")))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use std::io::Write as _;

    use age::x25519::Identity;

    use super::*;
    use crate::keys::generate;

    /// A Claude-like agent folder: a transcript and a companion file.
    struct Fixture {
        dir: tempfile::TempDir,
        id: Identity,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join("agent-home");
            std::fs::create_dir_all(root.join("s1/subagents")).unwrap();
            std::fs::write(root.join("s1.jsonl"), "{\"turn\":1}\n{\"turn\":2}\n").unwrap();
            std::fs::write(root.join("s1/subagents/a.jsonl"), [0u8, 159, 146, 150]).unwrap();
            std::fs::write(dir.path().join("checkpoints.bundle"), "git bundle bytes").unwrap();
            Self {
                dir,
                id: generate(),
            }
        }

        fn root(&self) -> PathBuf {
            self.dir.path().join("agent-home")
        }

        fn input(&self) -> BundleInput {
            BundleInput {
                agent: Some("claude".into()),
                agent_session_id: Some("s1".into()),
                project: PathBuf::from("/srv/demo"),
                session: serde_json::json!({"title": "Fix the store"}),
                created_ms: 1_700_000_000_000,
                agent_root: self.root(),
                agent_files: vec![
                    self.root().join("s1.jsonl"),
                    self.root().join("s1/subagents/a.jsonl"),
                ],
                records: vec![1, 2, 3],
                checkpoints: Some(self.dir.path().join("checkpoints.bundle")),
                transcript: "# Fix the store\n".into(),
            }
        }

        fn bundle(&self) -> PathBuf {
            self.dir.path().join("s1.termada")
        }

        fn write(&self) -> Manifest {
            write(&self.input(), &self.id, &self.bundle()).unwrap()
        }

        fn dest(&self) -> PathBuf {
            self.dir.path().join("out")
        }
    }

    fn sha(bytes: &[u8]) -> String {
        sha256_hex(bytes)
    }

    #[test]
    fn bundle_round_trips_byte_for_byte() {
        let f = Fixture::new();
        let manifest = f.write();
        let paths: Vec<&str> = manifest
            .files
            .iter()
            .map(|m| m.path.to_str().unwrap())
            .collect();
        assert_eq!(
            paths,
            [
                "agent/s1.jsonl",
                "agent/s1/subagents/a.jsonl",
                "termada/records.cbor",
                "termada/checkpoints.bundle",
                "transcript.md",
            ]
        );
        assert_eq!(manifest.version, BUNDLE_VERSION);
        assert_eq!(
            manifest.files[0].original.as_deref(),
            Some(f.root().join("s1.jsonl").as_path())
        );
        assert_eq!(manifest.files[2].original, None);
        assert_eq!(manifest.files[1].size, 4);
        assert_eq!(manifest.files[1].sha256, sha(&[0, 159, 146, 150]));

        assert_eq!(read_manifest(&f.bundle(), &f.id).unwrap(), manifest);
        let unpacked = unpack(&f.bundle(), &f.id, &f.dest()).unwrap();
        assert_eq!(unpacked, manifest);
        let read = |p: &str| std::fs::read(f.dest().join(p)).unwrap();
        assert_eq!(
            read("agent/s1.jsonl"),
            std::fs::read(f.root().join("s1.jsonl")).unwrap()
        );
        assert_eq!(read("agent/s1/subagents/a.jsonl"), [0, 159, 146, 150]);
        assert_eq!(read("termada/records.cbor"), [1, 2, 3]);
        assert_eq!(read("termada/checkpoints.bundle"), b"git bundle bytes");
        assert_eq!(read("transcript.md"), b"# Fix the store\n");
        assert!(f.dest().join("manifest.json").exists());
        assert!(!f.dir.path().join("s1.termada.partial").exists());
    }

    #[test]
    fn bundles_without_checkpoints_leave_the_entry_out() {
        let f = Fixture::new();
        let input = BundleInput {
            checkpoints: None,
            ..f.input()
        };
        let manifest = write(&input, &f.id, &f.bundle()).unwrap();
        assert!(
            !manifest
                .files
                .iter()
                .any(|m| m.path.ends_with("checkpoints.bundle"))
        );
    }

    #[test]
    fn damaged_bundles_are_refused() {
        let f = Fixture::new();
        f.write();
        let bytes = std::fs::read(f.bundle()).unwrap();
        let mut flipped = bytes.clone();
        let at = flipped.len() - 20;
        flipped[at] ^= 1;
        let truncated = &bytes[..bytes.len() - 30];
        for (n, damaged) in [flipped.as_slice(), truncated].into_iter().enumerate() {
            let path = f.dir.path().join(format!("bad{n}.termada"));
            std::fs::write(&path, damaged).unwrap();
            let dest = f.dir.path().join(format!("bad-out{n}"));
            let err = unpack(&path, &f.id, &dest).unwrap_err();
            assert!(err.to_string().contains("damaged"), "{err}");
            assert!(!dest.exists() || std::fs::read_dir(&dest).unwrap().next().is_none());
        }
    }

    #[test]
    fn wrong_identity_is_named() {
        let f = Fixture::new();
        f.write();
        let err = read_manifest(&f.bundle(), &generate()).unwrap_err();
        assert!(
            err.to_string().contains("encrypted to another archive key"),
            "{err}"
        );
        assert!(err.to_string().contains("recovery key"), "{err}");
    }

    /// A bundle whose one file entry is named `name`, written by hand so
    /// the tar crate's own path checks do not stop it.
    fn hostile(f: &Fixture, name: &str) -> PathBuf {
        let data = b"escaped";
        let manifest = Manifest {
            version: BUNDLE_VERSION,
            termada_version: "test".into(),
            created_ms: 0,
            agent: None,
            agent_session_id: None,
            project: PathBuf::from("/srv/demo"),
            session: serde_json::Value::Null,
            files: vec![ManifestFile {
                path: PathBuf::from(name),
                original: None,
                sha256: sha(data),
                size: 7,
            }],
        };
        let json = serde_json::to_vec(&manifest).unwrap();
        let mut tar = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_size(json.len() as u64);
        header.set_mode(0o600);
        tar.append_data(&mut header, "manifest.json", json.as_slice())
            .unwrap();
        let mut header = tar::Header::new_gnu();
        header.set_size(7);
        header.set_mode(0o600);
        header.set_entry_type(tar::EntryType::Regular);
        let raw = header.as_old_mut();
        raw.name[..name.len()].copy_from_slice(name.as_bytes());
        header.set_cksum();
        tar.append(&header, data.as_slice()).unwrap();
        let plain = zstd::encode_all(tar.into_inner().unwrap().as_slice(), 3).unwrap();
        let path = f.dir.path().join("hostile.termada");
        let recipient = f.id.to_public();
        let encryptor =
            age::Encryptor::with_recipients(std::iter::once(&recipient as &dyn age::Recipient))
                .unwrap();
        let mut out = encryptor
            .wrap_output(std::fs::File::create(&path).unwrap())
            .unwrap();
        out.write_all(&plain).unwrap();
        out.finish().unwrap();
        path
    }

    #[test]
    fn unpack_refuses_paths_outside() {
        let f = Fixture::new();
        // The absolute case points inside the temporary folder, so a broken
        // check cannot write anywhere real.
        let absolute = f.dir.path().join("abs-escape");
        for name in ["../escape", absolute.to_str().unwrap()] {
            let bundle = hostile(&f, name);
            let dest = f.dir.path().join("inner/out");
            std::fs::create_dir_all(f.dir.path().join("inner")).unwrap();
            let err = unpack(&bundle, &f.id, &dest).unwrap_err();
            assert!(err.to_string().contains("outside"), "{err}");
            assert!(!f.dir.path().join("inner/escape").exists());
            assert!(!absolute.exists());
        }
    }

    #[test]
    fn unpack_needs_an_empty_folder() {
        let f = Fixture::new();
        f.write();
        std::fs::create_dir_all(f.dest()).unwrap();
        std::fs::write(f.dest().join("already"), "here").unwrap();
        let err = unpack(&f.bundle(), &f.id, &f.dest()).unwrap_err();
        assert!(
            err.to_string().contains(&f.dest().display().to_string()),
            "{err}"
        );
        assert!(err.to_string().contains("empty"), "{err}");
    }

    #[test]
    fn unpack_leaves_other_folders_alone() {
        let f = Fixture::new();
        f.write();
        // A folder that happens to have the name a staging folder might use.
        let stranger = f.dir.path().join(".out.partial");
        std::fs::create_dir_all(&stranger).unwrap();
        std::fs::write(stranger.join("keep"), "mine").unwrap();
        unpack(&f.bundle(), &f.id, &f.dest()).unwrap();
        assert_eq!(
            std::fs::read_to_string(stranger.join("keep")).unwrap(),
            "mine"
        );
    }

    #[test]
    fn growing_source_is_reported() {
        let f = Fixture::new();
        let manifest = f.write();
        assert!(changed_sources(&manifest).is_empty());
        let transcript = f.root().join("s1.jsonl");
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&transcript)
            .unwrap();
        file.write_all(b"{\"turn\":3}\n").unwrap();
        assert_eq!(changed_sources(&manifest), [transcript]);
        unpack(&f.bundle(), &f.id, &f.dest()).unwrap();
        assert_eq!(
            std::fs::read_to_string(f.dest().join("agent/s1.jsonl")).unwrap(),
            "{\"turn\":1}\n{\"turn\":2}\n"
        );
    }

    #[test]
    fn files_outside_the_agent_root_are_refused() {
        let f = Fixture::new();
        let input = BundleInput {
            agent_files: vec![f.dir.path().join("checkpoints.bundle")],
            ..f.input()
        };
        let err = write(&input, &f.id, &f.bundle()).unwrap_err();
        assert!(err.to_string().contains("outside"), "{err}");
        assert!(!f.bundle().exists());
    }
}
