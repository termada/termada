//! A small S3 server for tests: one bucket, path-style requests over plain
//! HTTP/1.1 on `127.0.0.1`, objects in memory. It answers the requests the
//! archive store makes (put, get, head, delete, list, and multipart
//! uploads), ignores signatures, and can be told to fail the way real
//! services do.

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// A way for the server to fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// Every request answers `status` with the S3 error `code`.
    All {
        /// The HTTP status.
        status: u16,
        /// The S3 error code, such as `AccessDenied`.
        code: &'static str,
    },
    /// Every request answers 301 without a location, as S3 does for a
    /// bucket in another region.
    BareRedirect,
    /// Parts numbered `part` and up answer `status` with `code`.
    PartFrom {
        /// The first failing part number.
        part: u32,
        /// The HTTP status.
        status: u16,
        /// The S3 error code.
        code: &'static str,
    },
}

#[derive(Debug, Default)]
struct State {
    objects: BTreeMap<String, Vec<u8>>,
    uploads: HashMap<String, (String, BTreeMap<u32, Vec<u8>>)>,
    part_puts: Vec<(String, u32)>,
    fault: Option<Fault>,
    next_upload: u64,
}

/// A running server; it stops when dropped.
#[derive(Debug)]
pub struct FakeS3 {
    addr: SocketAddr,
    bucket: String,
    state: Arc<Mutex<State>>,
    stop: Arc<AtomicBool>,
}

impl FakeS3 {
    /// Starts a server holding the empty bucket `bucket`.
    ///
    /// # Panics
    /// When no local port can be bound.
    #[allow(clippy::expect_used)]
    pub fn start(bucket: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind a local port");
        let addr = listener.local_addr().expect("the bound address");
        let server = Self {
            addr,
            bucket: bucket.to_owned(),
            state: Arc::default(),
            stop: Arc::default(),
        };
        let (state, stop, bucket) = (
            server.state.clone(),
            server.stop.clone(),
            server.bucket.clone(),
        );
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(conn) = conn else { continue };
                let (state, bucket) = (state.clone(), bucket.clone());
                std::thread::spawn(move || serve(conn, &state, &bucket));
            }
        });
        server
    }

    /// The address to give the S3 client.
    pub fn endpoint(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    /// The object at `key`.
    pub fn object(&self, key: &str) -> Option<Vec<u8>> {
        self.state().objects.get(key).cloned()
    }

    /// Puts `bytes` at `key` directly.
    pub fn put_object(&self, key: &str, bytes: &[u8]) {
        self.state().objects.insert(key.to_owned(), bytes.to_vec());
    }

    /// Every object key.
    pub fn keys(&self) -> Vec<String> {
        self.state().objects.keys().cloned().collect()
    }

    /// The part numbers received for `key`, in order, failed ones left out.
    pub fn part_puts(&self, key: &str) -> Vec<u32> {
        self.state()
            .part_puts
            .iter()
            .filter(|(k, _)| k == key)
            .map(|(_, n)| *n)
            .collect()
    }

    /// Fails requests as `fault` says until [`FakeS3::clear`].
    pub fn fault(&self, fault: Fault) {
        self.state().fault = Some(fault);
    }

    /// Answers normally again.
    pub fn clear(&self) {
        self.state().fault = None;
    }
}

impl Drop for FakeS3 {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.addr);
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

struct Request {
    method: String,
    path: String,
    query: BTreeMap<String, String>,
    body: Vec<u8>,
    close: bool,
}

struct Response {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Response {
    fn ok(body: Vec<u8>) -> Self {
        Self {
            status: 200,
            headers: Vec::new(),
            body,
        }
    }

    fn status(status: u16) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    fn error(status: u16, code: &str) -> Self {
        let body = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Error><Code>{code}</Code>\
             <Message>{code}</Message></Error>"
        );
        Self {
            status,
            headers: vec![("Content-Type".into(), "application/xml".into())],
            body: body.into_bytes(),
        }
    }

    fn header(mut self, name: &str, value: String) -> Self {
        self.headers.push((name.to_owned(), value));
        self
    }
}

fn serve(conn: TcpStream, state: &Mutex<State>, bucket: &str) {
    let Ok(mut out) = conn.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(conn);
    while let Some(request) = read_request(&mut reader) {
        let response = answer(&request, state, bucket);
        if write_response(&mut out, &request, &response).is_err() || request.close {
            return;
        }
    }
}

fn read_request(reader: &mut BufReader<TcpStream>) -> Option<Request> {
    let mut line = String::new();
    if reader.read_line(&mut line).ok()? == 0 {
        return None;
    }
    let mut parts = line.split_whitespace();
    let method = parts.next()?.to_owned();
    let target = parts.next()?.to_owned();
    let mut length = 0;
    let mut chunked = false;
    let mut close = false;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).ok()? == 0 {
            return None;
        }
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        let (name, value) = header.split_once(':')?;
        let value = value.trim();
        match name.to_ascii_lowercase().as_str() {
            "content-length" => length = value.parse().ok()?,
            "transfer-encoding" => chunked = value.eq_ignore_ascii_case("chunked"),
            "connection" => close = value.eq_ignore_ascii_case("close"),
            _ => {}
        }
    }
    let body = if chunked {
        read_chunked(reader)?
    } else {
        let mut body = vec![0; length];
        reader.read_exact(&mut body).ok()?;
        body
    };
    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
    Some(Request {
        method,
        path: decode(path),
        query: query
            .split('&')
            .filter(|p| !p.is_empty())
            .map(|p| {
                let (k, v) = p.split_once('=').unwrap_or((p, ""));
                (decode(k), decode(v))
            })
            .collect(),
        body,
        close,
    })
}

fn read_chunked(reader: &mut BufReader<TcpStream>) -> Option<Vec<u8>> {
    let mut body = Vec::new();
    loop {
        let mut size = String::new();
        reader.read_line(&mut size).ok()?;
        let size = usize::from_str_radix(size.trim().split(';').next()?, 16).ok()?;
        let mut chunk = vec![0; size + 2];
        reader.read_exact(&mut chunk).ok()?;
        if size == 0 {
            return Some(body);
        }
        body.extend_from_slice(&chunk[..size]);
    }
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match (bytes[i], hex) {
            (b'%', Some(b)) => {
                out.push(b);
                i += 3;
            }
            (b'+', _) => {
                out.push(b' ');
                i += 1;
            }
            (b, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn write_response(out: &mut TcpStream, request: &Request, r: &Response) -> std::io::Result<()> {
    let mut head = format!("HTTP/1.1 {} {}\r\n", r.status, reason(r.status));
    for (name, value) in &r.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if !r.headers.iter().any(|(n, _)| n == "Content-Length") {
        head.push_str(&format!("Content-Length: {}\r\n", r.body.len()));
    }
    head.push_str("\r\n");
    out.write_all(head.as_bytes())?;
    if request.method != "HEAD" {
        out.write_all(&r.body)?;
    }
    out.flush()
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        204 => "No Content",
        301 => "Moved Permanently",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        _ => "Status",
    }
}

const MODIFIED: &str = "Mon, 19 Oct 2026 00:00:00 GMT";

fn etag(bytes: &[u8]) -> String {
    // FNV-1a: enough to tell objects apart in a test.
    let hash = bytes.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("\"{hash:016x}\"")
}

fn answer(request: &Request, state: &Mutex<State>, bucket: &str) -> Response {
    let mut s = lock(state);
    let path = request.path.trim_start_matches('/');
    let (name, key) = path.split_once('/').unwrap_or((path, ""));
    let part: Option<u32> = request.query.get("partNumber").and_then(|n| n.parse().ok());
    match s.fault {
        Some(Fault::All { status, code }) => return Response::error(status, code),
        Some(Fault::BareRedirect) => return Response::error(301, "PermanentRedirect"),
        Some(Fault::PartFrom {
            part: from,
            status,
            code,
        }) if part.is_some_and(|p| p >= from) => return Response::error(status, code),
        _ => {}
    }
    if name != bucket {
        return Response::error(404, "NoSuchBucket");
    }
    let upload = request.query.get("uploadId").cloned();
    match (request.method.as_str(), key.is_empty()) {
        ("GET", true) if request.query.get("list-type").map(String::as_str) == Some("2") => {
            list(&s, request.query.get("prefix").map_or("", String::as_str))
        }
        ("POST", true) if request.query.contains_key("delete") => {
            let listed = String::from_utf8_lossy(&request.body).into_owned();
            let deleted: String = tags(&listed, "Key")
                .into_iter()
                .map(|k| {
                    s.objects.remove(k);
                    format!("<Deleted><Key>{k}</Key></Deleted>")
                })
                .collect();
            Response::ok(
                format!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<DeleteResult>{deleted}</DeleteResult>"
                )
                .into_bytes(),
            )
        }
        ("POST", false) if request.query.contains_key("uploads") => {
            s.next_upload += 1;
            let id = format!("upload-{}", s.next_upload);
            s.uploads
                .insert(id.clone(), (key.to_owned(), BTreeMap::new()));
            Response::ok(
                format!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<InitiateMultipartUploadResult>\
                     <Bucket>{bucket}</Bucket><Key>{key}</Key><UploadId>{id}</UploadId>\
                     </InitiateMultipartUploadResult>"
                )
                .into_bytes(),
            )
        }
        ("PUT", false) => match (upload, part) {
            (Some(id), Some(number)) => {
                let Some((_, parts)) = s.uploads.get_mut(&id) else {
                    return Response::error(404, "NoSuchUpload");
                };
                parts.insert(number, request.body.clone());
                s.part_puts.push((key.to_owned(), number));
                Response::ok(Vec::new()).header("ETag", etag(&request.body))
            }
            _ => {
                s.objects.insert(key.to_owned(), request.body.clone());
                Response::ok(Vec::new()).header("ETag", etag(&request.body))
            }
        },
        ("POST", false) => {
            let Some(id) = upload else {
                return Response::error(400, "InvalidRequest");
            };
            let Some((_, parts)) = s.uploads.remove(&id) else {
                return Response::error(404, "NoSuchUpload");
            };
            let listed = String::from_utf8_lossy(&request.body).into_owned();
            let mut object = Vec::new();
            for number in tags(&listed, "PartNumber") {
                let Some(bytes) = number.parse().ok().and_then(|n: u32| parts.get(&n)) else {
                    return Response::error(400, "InvalidPart");
                };
                object.extend_from_slice(bytes);
            }
            let tag = etag(&object);
            s.objects.insert(key.to_owned(), object);
            Response::ok(
                format!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<CompleteMultipartUploadResult>\
                     <Bucket>{bucket}</Bucket><Key>{key}</Key><ETag>{tag}</ETag>\
                     </CompleteMultipartUploadResult>"
                )
                .into_bytes(),
            )
        }
        ("GET" | "HEAD", false) => match s.objects.get(key) {
            Some(bytes) => Response::ok(bytes.clone())
                .header("ETag", etag(bytes))
                .header("Last-Modified", MODIFIED.into()),
            None => Response::error(404, "NoSuchKey"),
        },
        ("DELETE", false) => {
            match upload {
                Some(id) => {
                    s.uploads.remove(&id);
                }
                None => {
                    s.objects.remove(key);
                }
            }
            Response::status(204)
        }
        _ => Response::error(400, "InvalidRequest"),
    }
}

fn list(s: &State, prefix: &str) -> Response {
    let contents: String = s
        .objects
        .iter()
        .filter(|(k, _)| k.starts_with(prefix))
        .map(|(k, v)| {
            format!(
                "<Contents><Key>{k}</Key><LastModified>2026-10-19T00:00:00.000Z</LastModified>\
                 <ETag>{}</ETag><Size>{}</Size></Contents>",
                etag(v),
                v.len()
            )
        })
        .collect();
    Response::ok(
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<ListBucketResult>\
             <Prefix>{prefix}</Prefix><IsTruncated>false</IsTruncated>{contents}</ListBucketResult>"
        )
        .into_bytes(),
    )
}

/// The text of every `<tag>…</tag>` in `xml`, in order.
fn tags<'a>(xml: &'a str, tag: &str) -> Vec<&'a str> {
    let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
    xml.split(open.as_str())
        .skip(1)
        .filter_map(|rest| rest.split(close.as_str()).next())
        .collect()
}
