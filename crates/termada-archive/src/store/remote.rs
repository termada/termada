//! An open store: the probe, uploads in one put or in resumable 8 MB
//! parts, and reading a bundle back to check or restore it.

use std::error::Error as _;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use futures::StreamExt;
use object_store::aws::{AmazonS3, AmazonS3Builder};
use object_store::client::{HttpError, HttpErrorKind};
use object_store::multipart::{MultipartStore, PartId};
use object_store::path::Path as Key;
use object_store::{ClientOptions, ObjectStore, ObjectStoreExt, PutPayload, RetryConfig};
use sha2::{Digest, Sha256};
use termada_config::StoreConfig;
use termada_proto::SessionId;

use super::{Credentials, StoreError, endpoint};

/// Bundles larger than this upload in parts of this size.
pub const PART_SIZE: u64 = 8 * 1024 * 1024;

/// How far an earlier multipart upload got: its ID and the IDs of parts
/// 1 to n, in order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Progress {
    /// The multipart upload, if one was started.
    pub upload_id: Option<String>,
    /// The parts it holds.
    pub parts: Vec<String>,
}

/// A step of an upload worth recording, so a later attempt can resume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UploadStep {
    /// The upload began: one put (`None`), or a new multipart upload.
    Started {
        /// The multipart upload's ID.
        upload_id: Option<String>,
    },
    /// Part `number` (from 1) is stored as `id`.
    Part {
        /// The part's number.
        number: u32,
        /// What the store calls it.
        id: String,
    },
}

/// An open store.
#[derive(Debug)]
pub struct Remote {
    /// The store's name.
    pub name: String,
    /// Its bucket.
    pub bucket: String,
    /// The region requests are signed for.
    pub region: String,
    /// Where it is reached, for messages.
    pub endpoint: String,
    prefix: String,
    s3: AmazonS3,
}

impl Remote {
    /// A client for `config` with `creds`, signing for `region`.
    pub fn open(
        config: &StoreConfig,
        creds: &Credentials,
        region: &str,
    ) -> Result<Self, StoreError> {
        let endpoint = endpoint(config);
        let mut builder = AmazonS3Builder::new()
            .with_bucket_name(&config.bucket)
            .with_region(region)
            .with_access_key_id(&creds.access_key_id)
            .with_secret_access_key(&creds.secret_access_key)
            .with_retry(RetryConfig {
                max_retries: 3,
                retry_timeout: Duration::from_secs(30),
                ..RetryConfig::default()
            })
            .with_client_options(
                ClientOptions::new()
                    .with_connect_timeout(Duration::from_secs(10))
                    .with_timeout(Duration::from_secs(300)),
            );
        if let Some(token) = &creds.session_token {
            builder = builder.with_token(token);
        }
        if let Some(endpoint) = &endpoint {
            builder = builder
                .with_endpoint(endpoint)
                .with_allow_http(endpoint.starts_with("http://"));
        }
        let s3 = builder.build().map_err(|e| StoreError::Setup {
            store: config.name.clone(),
            message: e.to_string(),
        })?;
        Ok(Self {
            name: config.name.clone(),
            bucket: config.bucket.clone(),
            region: region.to_owned(),
            endpoint: endpoint.unwrap_or_else(|| format!("s3.{region}.amazonaws.com")),
            prefix: config.prefix.clone(),
            s3,
        })
    }

    /// Writes, reads back, lists, and deletes a 1 KB object.
    pub async fn probe(&self) -> Result<(), StoreError> {
        let key = Key::from(format!("{}termada-probe-{}", self.prefix, SessionId::new()));
        let bytes: Vec<u8> = (0..1024_u32).map(|i| (i % 251) as u8).collect();
        self.s3
            .put(&key, PutPayload::from(bytes.clone()))
            .await
            .map_err(|e| self.failed(e))?;
        let checked = self.probe_back(&key, &bytes).await;
        let deleted = self.s3.delete(&key).await.map_err(|e| self.failed(e));
        checked.and(deleted)
    }

    async fn probe_back(&self, key: &Key, bytes: &[u8]) -> Result<(), StoreError> {
        let got = self
            .s3
            .get(key)
            .await
            .map_err(|e| self.failed(e))?
            .bytes()
            .await
            .map_err(|e| self.failed(e))?;
        if got.as_ref() != bytes {
            return Err(self.mismatch());
        }
        let folder = Some(self.prefix.trim_matches('/'))
            .filter(|p| !p.is_empty())
            .map(Key::from);
        let mut listed = self.s3.list(folder.as_ref());
        while let Some(meta) = listed.next().await {
            if meta.map_err(|e| self.failed(e))?.location == *key {
                return Ok(());
            }
        }
        Err(StoreError::Other {
            store: self.name.clone(),
            message: "the probe object was written but not listed".into(),
        })
    }

    /// Uploads `file` to `key`: in one put up to [`PART_SIZE`], else in
    /// parts, going on from `resume`. Each step worth recording is passed
    /// to `on` as it happens. An upload the store has forgotten starts
    /// again once.
    pub async fn upload(
        &self,
        file: &Path,
        key: &str,
        resume: Progress,
        on: &mut (dyn FnMut(UploadStep) + Send),
    ) -> Result<(), StoreError> {
        let key = &Key::from(key);
        let size = std::fs::metadata(file).map_err(io(file))?.len();
        if size <= PART_SIZE {
            on(UploadStep::Started { upload_id: None });
            let bytes = std::fs::read(file).map_err(io(file))?;
            self.s3
                .put(key, PutPayload::from(bytes))
                .await
                .map_err(|e| self.failed(e))?;
            return Ok(());
        }
        let count = size.div_ceil(PART_SIZE);
        let mut progress = resume;
        let mut restarted = false;
        loop {
            let id = match &progress.upload_id {
                Some(id) => id.clone(),
                None => {
                    let id = self
                        .s3
                        .create_multipart(key)
                        .await
                        .map_err(|e| self.failed(e))?;
                    on(UploadStep::Started {
                        upload_id: Some(id.clone()),
                    });
                    progress = Progress {
                        upload_id: Some(id.clone()),
                        parts: Vec::new(),
                    };
                    id
                }
            };
            match self
                .parts(file, key, &id, count, progress.parts.clone(), on)
                .await
            {
                Ok(()) => return Ok(()),
                Err(Parts::Forgotten) if !restarted => {
                    restarted = true;
                    progress = Progress::default();
                }
                Err(Parts::Forgotten) => {
                    return Err(StoreError::Other {
                        store: self.name.clone(),
                        message: "the store lost the multipart upload twice".into(),
                    });
                }
                Err(Parts::Failed(e)) => return Err(e),
            }
        }
    }

    /// Sends the parts after `done` and completes the upload.
    async fn parts(
        &self,
        file: &Path,
        key: &Key,
        id: &str,
        count: u64,
        done: Vec<String>,
        on: &mut (dyn FnMut(UploadStep) + Send),
    ) -> Result<(), Parts> {
        let fail = |e: object_store::Error| {
            if chain(&e).contains("NoSuchUpload") {
                Parts::Forgotten
            } else {
                Parts::Failed(self.failed(e))
            }
        };
        let mut parts: Vec<PartId> = done
            .into_iter()
            .map(|content_id| PartId { content_id })
            .collect();
        let id = id.to_owned();
        for index in (parts.len() as u64)..count {
            let bytes = read_part(file, index).map_err(|e| Parts::Failed(io(file)(e)))?;
            let part = self
                .s3
                .put_part(
                    key,
                    &id,
                    usize::try_from(index).unwrap_or(usize::MAX),
                    bytes.into(),
                )
                .await
                .map_err(fail)?;
            on(UploadStep::Part {
                number: u32::try_from(index + 1).unwrap_or(u32::MAX),
                id: part.content_id.clone(),
            });
            parts.push(part);
        }
        self.s3
            .complete_multipart(key, &id, parts)
            .await
            .map_err(fail)?;
        Ok(())
    }

    /// Reads `key` back and checks its SHA-256 against `sha256`.
    pub async fn verify(&self, key: &str, sha256: &str) -> Result<(), StoreError> {
        let got = self.stream_to(key, &mut std::io::sink()).await?;
        if got == sha256 {
            Ok(())
        } else {
            Err(self.mismatch())
        }
    }

    /// Downloads `key` to `to`: written to a temporary name beside it,
    /// checked against `sha256`, then renamed into place.
    pub async fn download(&self, key: &str, to: &Path, sha256: &str) -> Result<(), StoreError> {
        let (temp, mut file) = download_begin(to)?;
        let got = self.stream_to(key, &mut file).await;
        download_end(got, sha256, (temp, file), to, || self.mismatch())
    }

    /// Streams `key` into `out`; returns its SHA-256.
    async fn stream_to(
        &self,
        key: &str,
        out: &mut (dyn Write + Send),
    ) -> Result<String, StoreError> {
        let mut stream = self
            .s3
            .get(&Key::from(key))
            .await
            .map_err(|e| self.failed(e))?
            .into_stream();
        let mut hash = Sha256::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| self.failed(e))?;
            hash.update(&chunk);
            out.write_all(&chunk).map_err(|source| StoreError::Io {
                path: PathBuf::from(key),
                source,
            })?;
        }
        Ok(termada_support::sign::hex(&hash.finalize()))
    }

    fn mismatch(&self) -> StoreError {
        StoreError::Mismatch {
            store: self.name.clone(),
        }
    }

    /// `e` in plain words: the S3 error code it carries, or that the
    /// store could not be reached.
    fn failed(&self, e: object_store::Error) -> StoreError {
        let text = chain(&e);
        let mut unreachable = false;
        let mut innermost = None;
        let mut source = e.source();
        while let Some(s) = source {
            if let Some(h) = s.downcast_ref::<HttpError>() {
                unreachable |= matches!(h.kind(), HttpErrorKind::Connect | HttpErrorKind::Timeout);
            }
            innermost = Some(s.to_string());
            source = s.source();
        }
        let code = text
            .split_once("<Code>")
            .and_then(|(_, rest)| rest.split_once("</Code>"))
            .map(|(code, _)| code);
        let bucket = self.bucket.clone();
        match code {
            Some("AccessDenied" | "AllAccessDisabled") => StoreError::AccessDenied { bucket },
            Some("InvalidAccessKeyId" | "SignatureDoesNotMatch") => StoreError::BadKey,
            Some("NoSuchBucket") => StoreError::NoBucket { bucket },
            Some(
                "PermanentRedirect"
                | "AuthorizationHeaderMalformed"
                | "IllegalLocationConstraintException",
            ) => self.wrong_region(),
            Some("RequestTimeTooSkewed") => StoreError::ClockSkew,
            _ if text.contains("redirect without LOCATION") => self.wrong_region(),
            _ if unreachable => StoreError::Unreachable {
                endpoint: self.endpoint.clone(),
                cause: innermost.unwrap_or(text),
            },
            _ => StoreError::Other {
                store: self.name.clone(),
                message: e.to_string(),
            },
        }
    }

    fn wrong_region(&self) -> StoreError {
        StoreError::WrongRegion {
            bucket: self.bucket.clone(),
            region: self.region.clone(),
        }
    }
}

/// Why sending parts stopped.
enum Parts {
    /// The store no longer knows the multipart upload.
    Forgotten,
    /// Anything else.
    Failed(StoreError),
}

/// `e` and all its causes, as one line of text.
fn chain(e: &object_store::Error) -> String {
    let mut text = e.to_string();
    let mut source = e.source();
    while let Some(s) = source {
        text.push(' ');
        text.push_str(&s.to_string());
        source = s.source();
    }
    text
}

/// Part `index` (from 0) of `file`.
fn read_part(file: &Path, index: u64) -> std::io::Result<Vec<u8>> {
    let mut f = std::fs::File::open(file)?;
    f.seek(SeekFrom::Start(index * PART_SIZE))?;
    let mut bytes = Vec::with_capacity(usize::try_from(PART_SIZE).unwrap_or(0));
    f.take(PART_SIZE).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> StoreError {
    let path = path.to_path_buf();
    move |source| StoreError::Io { path, source }
}

/// A new file beside `to` for a download in progress, and its name.
pub(super) fn download_begin(to: &Path) -> Result<(PathBuf, std::fs::File), StoreError> {
    let temp = temp_beside(to);
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .map_err(io(&temp))?;
    Ok((temp, file))
}

/// Puts a download that hashed to `got` in place at `to` when it matches
/// `sha256`; else removes it, with `mismatch` as the error.
pub(super) fn download_end(
    got: Result<String, StoreError>,
    sha256: &str,
    (temp, file): (PathBuf, std::fs::File),
    to: &Path,
    mismatch: impl FnOnce() -> StoreError,
) -> Result<(), StoreError> {
    let result = match got {
        Ok(got) if got == sha256 => file
            .sync_all()
            .and_then(|()| std::fs::rename(&temp, to))
            .map_err(io(to)),
        Ok(_) => Err(mismatch()),
        Err(e) => Err(e),
    };
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

/// A new name beside `to` for a download in progress.
fn temp_beside(to: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = to.file_name().unwrap_or_default().to_string_lossy();
    to.with_file_name(format!(
        ".{name}.download-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}
