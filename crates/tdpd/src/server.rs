//! The Unix socket. One request per connection; requests are handed to the
//! event loop over a channel so all state lives on one thread.

use std::collections::VecDeque;
use std::ffi::CString;
use std::io::{self, BufReader};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use tdp_core::ipc::{Request, Response, read_message, write_message};

pub const SOCKET_GROUP: &str = "tdp";
const CLIENT_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CLIENTS: usize = 16;
const MAX_SUBSCRIBERS: usize = 8;
const WORKER_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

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

struct PoolState {
    queue: VecDeque<(UnixStream, ClientSlot)>,
    idle_workers: usize,
}

struct WorkerPool {
    state: Mutex<PoolState>,
    cv: Condvar,
    jobs: Sender<Job>,
    active_subscribers: Arc<AtomicUsize>,
    spawned_workers: Arc<AtomicUsize>,
}

/// Accepts connections on a background thread and serves each on a bounded,
/// reusable worker pool, so a slow client cannot block the others and idle
/// threads exit after `WORKER_IDLE_TIMEOUT`.
pub fn spawn(listener: UnixListener, jobs: Sender<Job>) {
    spawn_with_limit(listener, jobs, MAX_CLIENTS);
}

fn spawn_with_limit(
    listener: UnixListener,
    jobs: Sender<Job>,
    max_clients: usize,
) -> Arc<AtomicUsize> {
    let spawned_workers = Arc::new(AtomicUsize::new(0));
    let active = Arc::new(AtomicUsize::new(0));
    let pool = Arc::new(WorkerPool {
        state: Mutex::new(PoolState {
            queue: VecDeque::new(),
            idle_workers: 0,
        }),
        cv: Condvar::new(),
        jobs,
        active_subscribers: Arc::new(AtomicUsize::new(0)),
        spawned_workers: Arc::clone(&spawned_workers),
    });
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            match stream {
                Ok(s) => {
                    let Some(slot) = try_acquire(&active, max_clients) else {
                        log::warn!("too many concurrent clients; dropping connection");
                        continue;
                    };
                    dispatch_worker(&pool, s, slot);
                }
                Err(e) => log::warn!("accept failed: {e}"),
            }
        }
    });
    spawned_workers
}

fn dispatch_worker(pool: &Arc<WorkerPool>, stream: UnixStream, slot: ClientSlot) {
    let mut guard = pool.state.lock().expect("pool mutex poisoned");
    guard.queue.push_back((stream, slot));
    if guard.idle_workers > 0 {
        pool.cv.notify_one();
        return;
    }
    drop(guard);
    let pool_clone = Arc::clone(pool);
    if let Err(e) = std::thread::Builder::new().spawn(move || worker_loop(&pool_clone)) {
        log::warn!("cannot spawn client worker: {e}");
    } else {
        pool.spawned_workers.fetch_add(1, Ordering::Relaxed);
    }
}

fn worker_loop(pool: &WorkerPool) {
    loop {
        let next = {
            let mut guard = pool.state.lock().expect("pool mutex poisoned");
            loop {
                if let Some(item) = guard.queue.pop_front() {
                    break Some(item);
                }
                guard.idle_workers += 1;
                let (next_guard, timed_out) = pool
                    .cv
                    .wait_timeout(guard, WORKER_IDLE_TIMEOUT)
                    .expect("pool mutex poisoned");
                guard = next_guard;
                guard.idle_workers -= 1;
                if timed_out.timed_out() && guard.queue.is_empty() {
                    break None;
                }
            }
        };
        let Some((stream, slot)) = next else {
            return;
        };
        if let Err(e) = serve(stream, slot, &pool.jobs, &pool.active_subscribers) {
            log::debug!("client error: {e}");
        }
    }
}

fn serve(
    stream: UnixStream,
    slot: ClientSlot,
    jobs: &Sender<Job>,
    active_subscribers: &Arc<AtomicUsize>,
) -> io::Result<()> {
    stream.set_read_timeout(Some(CLIENT_TIMEOUT))?;
    stream.set_write_timeout(Some(CLIENT_TIMEOUT))?;
    let response = match read_message::<Request>(&mut BufReader::new(&stream)) {
        Ok(Some(Request::Subscribe)) => {
            let Some(sub_slot) = try_acquire(active_subscribers, MAX_SUBSCRIBERS) else {
                let err = Response::Error {
                    message: "too many subscribers".into(),
                };
                return write_message(&mut &stream, &err);
            };
            drop(slot);
            let jobs = jobs.clone();
            if let Err(e) = std::thread::Builder::new().spawn(move || {
                let _sub_slot = sub_slot;
                if let Err(e) = serve_subscriber(&stream, &jobs) {
                    log::debug!("subscriber error: {e}");
                }
            }) {
                log::warn!("cannot spawn subscriber thread: {e}");
            }
            return Ok(());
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

fn serve_subscriber(stream: &UnixStream, jobs: &Sender<Job>) -> io::Result<()> {
    stream.set_read_timeout(None)?;
    stream.set_write_timeout(Some(CLIENT_TIMEOUT))?;
    let (tx, rx) = mpsc::channel();
    jobs.send(Job::Subscribe(tx)).map_err(io::Error::other)?;
    for msg in rx {
        write_message(&mut &*stream, &msg)?;
    }
    Ok(())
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
    fn worker_pool_reuses_threads_across_requests() {
        let dir = std::env::temp_dir().join(format!("tdpd-sock-reuse-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tdpd.sock");
        let listener = bind(&path).unwrap();

        let (tx, rx) = mpsc::channel::<Job>();
        let spawned = spawn_with_limit(listener, tx, MAX_CLIENTS);
        std::thread::spawn(move || {
            for job in rx {
                if let Job::Request(req, reply) = job {
                    let _ = reply.send(Response::Error {
                        message: format!("{req:?}"),
                    });
                }
            }
        });

        for _ in 0..8 {
            let resp = call(&path, &Request::List).unwrap();
            assert_eq!(
                resp,
                Response::Error {
                    message: "List".into()
                }
            );
            // Wait briefly so the worker returns to idle before the next sequential request.
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(spawned.load(Ordering::Relaxed), 1);
        std::fs::remove_dir_all(dir).unwrap();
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
