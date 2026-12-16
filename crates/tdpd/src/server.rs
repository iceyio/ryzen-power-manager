//! The Unix socket. One request per connection; requests are handed to the
//! event loop over a channel so all state lives on one thread.

use std::ffi::CString;
use std::io::{self, BufReader};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::time::Duration;
use tdp_core::ipc::{Request, Response, read_message, write_message};

pub const SOCKET_GROUP: &str = "tdp";
const CLIENT_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CLIENTS: usize = 16;

pub type Job = (Request, Sender<Response>);

/// Binds the socket: mode 0660 and group `tdp` if that group exists,
/// otherwise 0600 (owner only).
pub fn bind(path: &Path) -> anyhow::Result<UnixListener> {
    // Remove a stale socket from a previous run, but never a regular file.
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        anyhow::ensure!(
            meta.file_type().is_socket(),
            "{} exists and is not a socket",
            path.display()
        );
        std::fs::remove_file(path)?;
    }
    let listener = UnixListener::bind(path)?;
    let mode = if let Some(gid) = group_id(SOCKET_GROUP) {
        match std::os::unix::fs::chown(path, None, Some(gid)) {
            Ok(()) => 0o660,
            Err(e) => {
                log::warn!(
                    "cannot give {} to group {SOCKET_GROUP}: {e}; socket is owner-only",
                    path.display()
                );
                0o600
            }
        }
    } else {
        log::warn!("group '{SOCKET_GROUP}' does not exist; socket is owner-only");
        0o600
    };
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
    Ok(listener)
}

/// Looks up a group id. Called once at startup, before other threads exist
/// (getgrnam is not thread-safe).
fn group_id(name: &str) -> Option<u32> {
    let cname = CString::new(name).ok()?;
    // SAFETY: cname is a valid C string; the returned pointer is read
    // immediately and not kept.
    let grp = unsafe { libc::getgrnam(cname.as_ptr()) };
    // SAFETY: non-null pointers from getgrnam point to a valid struct group.
    (!grp.is_null()).then(|| unsafe { (*grp).gr_gid })
}

struct ClientSlot(Arc<AtomicUsize>);

impl Drop for ClientSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn try_acquire(active: &Arc<AtomicUsize>, max: usize) -> Option<ClientSlot> {
    let mut cur = active.load(Ordering::Acquire);
    while cur < max {
        match active.compare_exchange_weak(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return Some(ClientSlot(Arc::clone(active))),
            Err(next) => cur = next,
        }
    }
    None
}

/// Accepts connections on a background thread and serves each on its own
/// thread, so a slow client cannot block the others.
pub fn spawn(listener: UnixListener, jobs: Sender<Job>) {
    spawn_with_limit(listener, jobs, MAX_CLIENTS);
}

fn spawn_with_limit(listener: UnixListener, jobs: Sender<Job>, max_clients: usize) {
    let active = Arc::new(AtomicUsize::new(0));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            match stream {
                Ok(s) => {
                    let Some(slot) = try_acquire(&active, max_clients) else {
                        log::warn!("too many concurrent clients; dropping connection");
                        continue;
                    };
                    let jobs = jobs.clone();
                    if let Err(e) = std::thread::Builder::new().spawn(move || {
                        let _slot = slot;
                        if let Err(e) = serve(s, &jobs) {
                            log::debug!("client error: {e}");
                        }
                    }) {
                        log::warn!("cannot spawn client thread: {e}");
                    }
                }
                Err(e) => log::warn!("accept failed: {e}"),
            }
        }
    });
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "owning the stream closes it when the reply is sent"
)]
fn serve(stream: UnixStream, jobs: &Sender<Job>) -> io::Result<()> {
    stream.set_read_timeout(Some(CLIENT_TIMEOUT))?;
    stream.set_write_timeout(Some(CLIENT_TIMEOUT))?;
    let response = match read_message::<Request>(&mut BufReader::new(&stream)) {
        Ok(Some(req)) => {
            let (tx, rx) = mpsc::channel();
            jobs.send((req, tx)).map_err(io::Error::other)?;
            rx.recv().map_err(io::Error::other)?
        }
        Ok(None) => return Ok(()),
        Err(e) => Response::Error {
            message: format!("bad request: {e}"),
        },
    };
    write_message(&mut &stream, &response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tdp_core::ipc::call;

    #[test]
    fn serves_requests_and_rejects_garbage() {
        let dir = std::env::temp_dir().join(format!("tdpd-sock-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tdpd.sock");
        let listener = bind(&path).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert!(mode == 0o600 || mode == 0o660, "{mode:o}");

        let (tx, rx) = mpsc::channel::<Job>();
        spawn(listener, tx);
        std::thread::spawn(move || {
            for (req, reply) in rx {
                let _ = reply.send(Response::Error {
                    message: format!("{req:?}"),
                });
            }
        });

        // A client that connects and never sends must not block others.
        let _idle = UnixStream::connect(&path).unwrap();
        let start = std::time::Instant::now();
        let resp = call(&path, &Request::List).unwrap();
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "blocked by idle client"
        );
        assert_eq!(
            resp,
            Response::Error {
                message: "List".into()
            }
        );

        let mut s = UnixStream::connect(&path).unwrap();
        std::io::Write::write_all(&mut s, b"{\"cmd\":\"rm -rf\"}\n").unwrap();
        let resp: Response = read_message(&mut BufReader::new(&s)).unwrap().unwrap();
        assert!(matches!(resp, Response::Error { message } if message.starts_with("bad request")));

        // A second bind replaces the stale socket; a regular file is refused.
        drop(bind(&path).unwrap());
        let file = dir.join("not-a-socket");
        std::fs::write(&file, "x").unwrap();
        assert!(bind(&file).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn drops_connections_above_limit() {
        let dir = std::env::temp_dir().join(format!("tdpd-sock-limit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tdpd.sock");
        let listener = bind(&path).unwrap();

        let (tx, rx) = mpsc::channel::<Job>();
        spawn_with_limit(listener, tx, 1);

        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut first = true;
            for (req, reply) in rx {
                if first {
                    first = false;
                    let _ = entered_tx.send(());
                    let _ = release_rx.recv();
                }
                let _ = reply.send(Response::Error {
                    message: format!("{req:?}"),
                });
            }
        });

        let path1 = path.clone();
        let client1 = std::thread::spawn(move || call(&path1, &Request::List));
        entered_rx.recv().unwrap();

        let start = std::time::Instant::now();
        assert!(call(&path, &Request::List).is_err());
        assert!(start.elapsed() < Duration::from_secs(1));

        release_tx.send(()).unwrap();
        assert!(client1.join().unwrap().is_ok());

        // Once the slot is freed, new connections succeed again. The slot is
        // freed after the reply is sent, so client1 can return a little first.
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while call(&path, &Request::List).is_err() {
            assert!(std::time::Instant::now() < deadline, "slot never freed");
            std::thread::sleep(Duration::from_millis(10));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
