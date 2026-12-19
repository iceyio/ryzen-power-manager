//! The Unix socket. One request per connection; requests are handed to the
//! event loop over a channel so all state lives on one thread.

use std::ffi::CString;
use std::io::{self, BufReader};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::Duration;
use tdp_core::ipc::{Request, Response, read_message, write_message};

pub const SOCKET_GROUP: &str = "tdp";
const CLIENT_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CLIENTS: usize = 16;
const MAX_SUBSCRIBERS: usize = 8;
/// How often an idle subscriber is checked for a closed connection.
const SUBSCRIBER_CHECK: Duration = Duration::from_secs(30);

pub enum Job {
    Request(Request, Sender<Response>),
    Subscribe(Sender<Response>),
}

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
    let subscribers = Arc::new(AtomicUsize::new(0));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            match stream {
                Ok(s) => {
                    let Some(slot) = try_acquire(&active, max_clients) else {
                        log::warn!("too many concurrent clients; dropping connection");
                        continue;
                    };
                    let jobs = jobs.clone();
                    let subscribers = Arc::clone(&subscribers);
                    if let Err(e) = std::thread::Builder::new().spawn(move || {
                        if let Err(e) = serve(s, slot, &jobs, &subscribers) {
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
    reason = "owning the stream and slot closes and frees them when the reply is sent"
)]
fn serve(
    stream: UnixStream,
    slot: ClientSlot,
    jobs: &Sender<Job>,
    subscribers: &Arc<AtomicUsize>,
) -> io::Result<()> {
    stream.set_read_timeout(Some(CLIENT_TIMEOUT))?;
    stream.set_write_timeout(Some(CLIENT_TIMEOUT))?;
    let response = match read_message::<Request>(&mut BufReader::new(&stream)) {
        Ok(Some(Request::Subscribe)) => {
            let Some(_sub_slot) = try_acquire(subscribers, MAX_SUBSCRIBERS) else {
                let err = Response::Error {
                    message: "too many subscribers".into(),
                };
                return write_message(&mut &stream, &err);
            };
            // A subscriber stays connected; it must not hold a client slot.
            drop(slot);
            return serve_subscriber(&stream, jobs, SUBSCRIBER_CHECK);
        }
        Ok(Some(req)) => {
            let (tx, rx) = mpsc::channel();
            jobs.send(Job::Request(req, tx)).map_err(io::Error::other)?;
            rx.recv().map_err(io::Error::other)?
        }
        Ok(None) => return Ok(()),
        Err(e) => Response::Error {
            message: format!("bad request: {e}"),
        },
    };
    write_message(&mut &stream, &response)
}

/// Pushes snapshots until the client goes away. Updates come only when state
/// changes, so the client is also checked every `check`: otherwise a closed
/// one would hold its subscriber slot until the next change.
fn serve_subscriber(stream: &UnixStream, jobs: &Sender<Job>, check: Duration) -> io::Result<()> {
    stream.set_read_timeout(None)?;
    stream.set_write_timeout(Some(CLIENT_TIMEOUT))?;
    let (tx, rx) = mpsc::channel();
    jobs.send(Job::Subscribe(tx)).map_err(io::Error::other)?;
    loop {
        match rx.recv_timeout(check) {
            Ok(msg) => write_message(&mut &*stream, &msg)?,
            Err(RecvTimeoutError::Timeout) if peer_closed(stream) => return Ok(()),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
    }
}

/// Whether the client closed its end. Subscribers send nothing after the
/// request, so a zero-byte peek means end of stream.
fn peer_closed(stream: &UnixStream) -> bool {
    let mut byte = 0u8;
    // SAFETY: the fd is open for the life of `stream`; the buffer is one valid byte.
    let n = unsafe {
        libc::recv(
            stream.as_raw_fd(),
            (&raw mut byte).cast(),
            1,
            libc::MSG_PEEK | libc::MSG_DONTWAIT,
        )
    };
    n == 0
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
            for job in rx {
                if let Job::Request(req, reply) = job {
                    let _ = reply.send(Response::Error {
                        message: format!("{req:?}"),
                    });
                }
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
            for job in rx {
                if let Job::Request(req, reply) = job {
                    if first {
                        first = false;
                        let _ = entered_tx.send(());
                        let _ = release_rx.recv();
                    }
                    let _ = reply.send(Response::Error {
                        message: format!("{req:?}"),
                    });
                }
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

    #[test]
    fn closed_subscriber_frees_its_thread_without_an_update() {
        let (server, client) = UnixStream::pair().unwrap();
        let (tx, rx) = mpsc::channel::<Job>();
        let t =
            std::thread::spawn(move || serve_subscriber(&server, &tx, Duration::from_millis(20)));
        // Kept alive, so only the closed client can end the thread.
        let Job::Subscribe(_updates) = rx.recv().unwrap() else {
            panic!("expected subscribe");
        };
        std::thread::sleep(Duration::from_millis(100));
        assert!(!t.is_finished(), "an open subscriber was dropped");

        drop(client);
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while !t.is_finished() {
            assert!(
                std::time::Instant::now() < deadline,
                "closed subscriber kept"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        t.join().unwrap().unwrap();
    }

    #[test]
    fn subscribe_streams_snapshots_and_cleans_up_on_disconnect() {
        let dir = std::env::temp_dir().join(format!("tdpd-sock-sub-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tdpd.sock");
        let listener = bind(&path).unwrap();

        let (tx, rx) = mpsc::channel::<Job>();
        spawn(listener, tx);

        let (sub_send, sub_recv) = mpsc::channel();
        std::thread::spawn(move || {
            for job in rx {
                if let Job::Subscribe(sub_tx) = job {
                    let _ = sub_tx.send(Response::Error {
                        message: "init".into(),
                    });
                    let _ = sub_send.send(sub_tx);
                }
            }
        });

        let stream = UnixStream::connect(&path).unwrap();
        write_message(&mut &stream, &Request::Subscribe).unwrap();
        let mut reader = BufReader::new(&stream);
        assert_eq!(
            read_message::<Response>(&mut reader).unwrap(),
            Some(Response::Error {
                message: "init".into()
            })
        );

        let sub_tx = sub_recv.recv().unwrap();
        sub_tx
            .send(Response::Error {
                message: "update".into(),
            })
            .unwrap();
        assert_eq!(
            read_message::<Response>(&mut reader).unwrap(),
            Some(Response::Error {
                message: "update".into()
            })
        );

        drop(reader);
        drop(stream);
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while sub_tx
            .send(Response::Error {
                message: "ping".into(),
            })
            .is_ok()
        {
            assert!(
                std::time::Instant::now() < deadline,
                "subscriber never cleaned up"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
