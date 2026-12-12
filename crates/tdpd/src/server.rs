//! The Unix socket. One request per connection; requests are handed to the
//! event loop over a channel so all state lives on one thread.

use std::ffi::CString;
use std::io::{self, BufReader};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::mpsc::{self, Sender};
use std::time::Duration;
use tdp_core::ipc::{Request, Response, read_message, write_message};

pub const SOCKET_GROUP: &str = "tdp";
const CLIENT_TIMEOUT: Duration = Duration::from_secs(5);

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
    let mode = match group_id(SOCKET_GROUP) {
        Some(gid) => match std::os::unix::fs::chown(path, None, Some(gid)) {
            Ok(()) => 0o660,
            Err(e) => {
                log::warn!(
                    "cannot give {} to group {SOCKET_GROUP}: {e}; socket is owner-only",
                    path.display()
                );
                0o600
            }
        },
        None => {
            log::warn!("group '{SOCKET_GROUP}' does not exist; socket is owner-only");
            0o600
        }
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

/// Accepts connections on a background thread and serves each on its own
/// thread, so a slow client cannot block the others.
pub fn spawn(listener: UnixListener, jobs: Sender<Job>) {
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            match stream {
                Ok(s) => {
                    let jobs = jobs.clone();
                    std::thread::spawn(move || {
                        if let Err(e) = serve(s, &jobs) {
                            log::debug!("client error: {e}");
                        }
                    });
                }
                Err(e) => log::warn!("accept failed: {e}"),
            }
        }
    });
}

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
}
