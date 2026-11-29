//! The local socket Termada's processes talk over.
//!
//! On Unix it is a Unix socket at a path. Windows has no equivalent in the
//! standard library or Tokio, so the path holds a private file naming a
//! loopback port and a secret, and a connection proves it read the file by
//! sending the secret first. Either way, only the user who can read the path
//! can connect.

use std::io;
use std::path::Path;

/// One end of a local connection.
#[cfg(unix)]
pub type Stream = std::os::unix::net::UnixStream;
/// One end of a local connection.
#[cfg(windows)]
pub type Stream = std::net::TcpStream;

/// One end of a local connection, for async code.
#[cfg(unix)]
pub type AsyncStream = tokio::net::UnixStream;
/// One end of a local connection, for async code.
#[cfg(windows)]
pub type AsyncStream = tokio::net::TcpStream;

/// Connects to the socket at `path`.
#[cfg(unix)]
pub fn connect(path: &Path) -> io::Result<Stream> {
    Stream::connect(path)
}

/// Connects to the socket at `path`.
#[cfg(windows)]
pub fn connect(path: &Path) -> io::Result<Stream> {
    use std::io::Write;
    let (port, secret) = windows::read_address(path)?;
    let mut stream = Stream::connect((std::net::Ipv4Addr::LOCALHOST, port))?;
    stream.set_nodelay(true)?;
    stream.write_all(&secret)?;
    Ok(stream)
}

/// Connects to the socket at `path`, for async code.
#[cfg(unix)]
pub async fn connect_async(path: &Path) -> io::Result<AsyncStream> {
    AsyncStream::connect(path).await
}

/// Connects to the socket at `path`, for async code.
#[cfg(windows)]
pub async fn connect_async(path: &Path) -> io::Result<AsyncStream> {
    use tokio::io::AsyncWriteExt;
    let (port, secret) = windows::read_address(path)?;
    let mut stream = AsyncStream::connect((std::net::Ipv4Addr::LOCALHOST, port)).await?;
    stream.set_nodelay(true)?;
    stream.write_all(&secret).await?;
    Ok(stream)
}

/// Two connected ends, for a bridge inside one process.
#[cfg(unix)]
pub fn pair() -> io::Result<(Stream, Stream)> {
    Stream::pair()
}

/// Two connected ends, for a bridge inside one process.
#[cfg(windows)]
pub fn pair() -> io::Result<(Stream, Stream)> {
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
    let ours = Stream::connect(listener.local_addr()?)?;
    let expected = ours.local_addr()?;
    loop {
        let (theirs, from) = listener.accept()?;
        // Another program may reach the port first; only our own end counts.
        if from == expected {
            ours.set_nodelay(true)?;
            theirs.set_nodelay(true)?;
            return Ok((ours, theirs));
        }
    }
}

/// Listens at `path` for blocking connections.
#[cfg(unix)]
pub fn bind(path: &Path) -> io::Result<Listener> {
    let listener = std::os::unix::net::UnixListener::bind(path)?;
    owner_only(path)?;
    Ok(Listener(listener))
}

/// Listens at `path` for blocking connections.
#[cfg(windows)]
pub fn bind(path: &Path) -> io::Result<Listener> {
    let inner = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
    let secret = windows::publish(path, inner.local_addr()?.port())?;
    Ok(Listener { inner, secret })
}

/// Listens at `path` for async connections.
#[cfg(unix)]
pub fn bind_async(path: &Path) -> io::Result<AsyncListener> {
    let listener = tokio::net::UnixListener::bind(path)?;
    owner_only(path)?;
    Ok(AsyncListener(listener))
}

#[cfg(unix)]
fn owner_only(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
}

/// Listens at `path` for async connections.
#[cfg(windows)]
pub fn bind_async(path: &Path) -> io::Result<AsyncListener> {
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
    listener.set_nonblocking(true)?;
    let secret = windows::publish(path, listener.local_addr()?.port())?;
    let inner = tokio::net::TcpListener::from_std(listener)?;
    Ok(AsyncListener { inner, secret })
}

/// A socket accepting blocking connections.
#[cfg(unix)]
#[derive(Debug)]
pub struct Listener(std::os::unix::net::UnixListener);

/// A socket accepting blocking connections.
#[cfg(windows)]
#[derive(Debug)]
pub struct Listener {
    inner: std::net::TcpListener,
    secret: windows::Secret,
}

impl Listener {
    /// The next connection.
    #[cfg(unix)]
    pub fn accept(&self) -> io::Result<Stream> {
        self.0.accept().map(|(stream, _)| stream)
    }

    /// The next connection that knows the secret.
    #[cfg(windows)]
    pub fn accept(&self) -> io::Result<Stream> {
        use std::io::Read;
        loop {
            let (mut stream, _) = self.inner.accept()?;
            stream.set_read_timeout(Some(windows::PROOF_LIMIT))?;
            let mut given = [0u8; windows::SECRET_LEN];
            if stream.read_exact(&mut given).is_ok() && windows::same(&given, &self.secret) {
                stream.set_read_timeout(None)?;
                stream.set_nodelay(true)?;
                return Ok(stream);
            }
        }
    }
}

/// A socket accepting async connections.
#[cfg(unix)]
#[derive(Debug)]
pub struct AsyncListener(tokio::net::UnixListener);

/// A socket accepting async connections.
#[cfg(windows)]
#[derive(Debug)]
pub struct AsyncListener {
    inner: tokio::net::TcpListener,
    secret: windows::Secret,
}

impl AsyncListener {
    /// The next connection.
    #[cfg(unix)]
    pub async fn accept(&self) -> io::Result<AsyncStream> {
        self.0.accept().await.map(|(stream, _)| stream)
    }

    /// The next connection that knows the secret.
    #[cfg(windows)]
    pub async fn accept(&self) -> io::Result<AsyncStream> {
        use tokio::io::AsyncReadExt;
        loop {
            let (mut stream, _) = self.inner.accept().await?;
            let mut given = [0u8; windows::SECRET_LEN];
            let read = tokio::time::timeout(windows::PROOF_LIMIT, stream.read_exact(&mut given));
            if matches!(read.await, Ok(Ok(_))) && windows::same(&given, &self.secret) {
                stream.set_nodelay(true)?;
                return Ok(stream);
            }
        }
    }
}

/// The PID at the other end of the connection.
#[cfg(unix)]
pub fn async_peer_pid(stream: &AsyncStream) -> Option<u32> {
    let pid = stream.peer_cred().ok()?.pid()?;
    u32::try_from(pid).ok()
}

/// The PID at the other end of the connection.
#[cfg(windows)]
pub fn async_peer_pid(stream: &AsyncStream) -> Option<u32> {
    windows::owner(stream.peer_addr().ok()?, stream.local_addr().ok()?)
}

/// The PID at the other end of the connection.
#[cfg(windows)]
pub fn peer_pid(stream: &Stream) -> Option<u32> {
    windows::owner(stream.peer_addr().ok()?, stream.local_addr().ok()?)
}

#[cfg(windows)]
mod windows {
    use std::io;
    use std::net::SocketAddr;
    use std::path::Path;
    use std::time::Duration;

    pub(super) const SECRET_LEN: usize = 32;
    /// How long a new connection has to prove it knows the secret.
    pub(super) const PROOF_LIMIT: Duration = Duration::from_secs(2);

    pub(super) type Secret = [u8; SECRET_LEN];

    /// Makes a secret and writes it with `port` to the private file `path`.
    pub(super) fn publish(path: &Path, port: u16) -> io::Result<Secret> {
        let secret: Secret = crate::sign::random_bytes()?;
        let hex: String = secret.iter().map(|b| format!("{b:02x}")).collect();
        crate::fs::write_private(path, format!("{port} {hex}\n").as_bytes())?;
        Ok(secret)
    }

    /// The port and secret in the file at `path`.
    pub(super) fn read_address(path: &Path) -> io::Result<(u16, Secret)> {
        let text = std::fs::read_to_string(path)?;
        let bad = || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} is not a Termada socket file", path.display()),
            )
        };
        let (port, hex) = text.trim().split_once(' ').ok_or_else(bad)?;
        let port = port.parse().map_err(|_| bad())?;
        if hex.len() != SECRET_LEN * 2 || !hex.is_ascii() {
            return Err(bad());
        }
        let mut secret = [0u8; SECRET_LEN];
        for (i, byte) in secret.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).map_err(|_| bad())?;
        }
        Ok((port, secret))
    }

    /// The process holding the local end `from` of a connection to `to`.
    pub(super) fn owner(from: SocketAddr, to: SocketAddr) -> Option<u32> {
        use windows_sys::Win32::NetworkManagement::IpHelper::TCP_TABLE_OWNER_PID_CONNECTIONS;
        use windows_sys::Win32::Networking::WinSock::AF_INET;
        /// A table row's fields: state, local address, local port, remote
        /// address, remote port, owner.
        const ROW: usize = 6;
        let table = crate::process::tcp_table(AF_INET, TCP_TABLE_OWNER_PID_CONNECTIONS)?;
        let count = *table.first()? as usize;
        let port = crate::process::table_port;
        table
            .get(1..)?
            .chunks_exact(ROW)
            .take(count)
            .find(|row| port(row[2]) == from.port() && port(row[4]) == to.port())
            .map(|row| row[5])
    }

    /// Compares two secrets in time that does not depend on where they
    /// differ.
    pub(super) fn same(a: &Secret, b: &Secret) -> bool {
        a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
    }
}
