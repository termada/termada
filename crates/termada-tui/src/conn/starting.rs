//! Starts the daemon and connects to it.

use super::*;

/// Starts the daemon in the background, logging to `endpoint.log`. A
/// client run by an agent does not pass that agent's markers on.
pub fn autostart(endpoint: &Endpoint) -> io::Result<()> {
    if let Some(dir) = endpoint.log.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let log = File::options()
        .create(true)
        .append(true)
        .open(&endpoint.log)?;
    let mut command = Command::new(&endpoint.bin);
    for name in termada_agents::session_env().iter() {
        command.env_remove(name);
    }
    let child = termada_support::process::as_service(
        command
            .arg("daemon")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log),
    )
    .spawn()?;
    // Reaped if it exits (for example, another daemon won the race).
    reap(child);
    Ok(())
}

/// Waits for `child` on its own thread so it leaves no zombie. Without a
/// thread it stays a zombie until this process exits, which harms nothing.
pub(crate) fn reap(mut child: std::process::Child) {
    let _ = std::thread::Builder::new()
        .name("reap".into())
        .spawn(move || child.wait());
}

pub(super) fn not_running(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    )
}

/// Tries `attempt` until it stops failing with "no daemon here", starting
/// the daemon once, within `limit`.
pub(super) fn with_daemon<T>(
    endpoint: &Endpoint,
    limit: Duration,
    mut attempt: impl FnMut() -> Result<T, ConnError>,
) -> Result<T, ConnError> {
    let deadline = Instant::now() + limit;
    let mut started = false;
    loop {
        match attempt() {
            Ok(c) => return Ok(c),
            Err(ConnError::Io { source, .. }) if not_running(&source) => {
                if !started {
                    started = true;
                    autostart(endpoint).map_err(|source| ConnError::Io {
                        path: endpoint.bin.clone(),
                        source,
                    })?;
                }
            }
            Err(e) => return Err(e),
        }
        if Instant::now() >= deadline {
            return Err(ConnError::NoDaemon(
                limit,
                endpoint.log.display().to_string(),
            ));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Connects to this machine's daemon as `hello`, starting it if none
/// answers, within `limit`.
pub fn connect(
    endpoint: &Endpoint,
    limit: Duration,
    hello: &Hello,
) -> Result<(Conn, Reader), ConnError> {
    with_daemon(endpoint, limit, || Conn::open(&endpoint.sock, hello))
}

/// The daemon socket itself, with no hello, starting the daemon if none
/// answers: what `termada gate` joins to its stdin and stdout.
pub fn connect_socket(
    endpoint: &Endpoint,
    limit: Duration,
) -> Result<termada_support::local::Stream, ConnError> {
    with_daemon(endpoint, limit, || {
        termada_support::local::connect(&endpoint.sock).map_err(|source| ConnError::Io {
            path: endpoint.sock.clone(),
            source,
        })
    })
}
