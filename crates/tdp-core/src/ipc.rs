//! Newline-delimited JSON protocol between `tdpd` and its clients.
//!
//! Clients only name profiles from the root-owned config; there is no request
//! that carries raw wattages.

use crate::cpu::CpuClass;
use crate::mode::Mode;
use crate::ryzenadj::Info;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Longest accepted message line, to bound memory use per client.
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024;
const CLIENT_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    /// With `info`, the reply includes live `ryzenadj --info` values. That
    /// runs ryzenadj as root, so pollers such as the tray leave it off.
    Status {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        info: bool,
    },
    List,
    /// Pin a profile (manual mode).
    Set {
        profile: String,
    },
    /// Return to AC/battery switching.
    Auto,
    Reapply,
    /// Re-read the config file.
    Reload,
    /// The last five minutes of temperature and power usage readings.
    History,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    Status(Status),
    Profiles {
        profiles: Vec<ProfileSummary>,
    },
    Error {
        message: String,
    },
    /// `(seconds ago, value)` pairs, oldest first: °C, watts, GHz and
    /// percent. Older daemons send no clock or usage.
    History {
        temp: Vec<(f32, f32)>,
        power: Vec<(f32, f32)>,
        #[serde(default)]
        clock: Vec<(f32, f32)>,
        #[serde(default)]
        usage: Vec<(f32, f32)>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub mode: Mode,
    pub active_profile: String,
    /// `None` when the machine has no Mains power supply.
    pub on_ac: Option<bool>,
    pub cpu_model: String,
    pub cpu_class: CpuClass,
    pub dry_run: bool,
    pub last_apply: Option<ApplyRecord>,
    /// The active profile was requested too soon after the last apply and
    /// will be applied on the daemon's next tick (within ~2 s).
    #[serde(default)]
    pub apply_pending: bool,
    pub info: Option<Info>,
    pub info_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyRecord {
    pub profile: String,
    /// What triggered it, e.g. "startup", "resume", "ac change".
    pub reason: String,
    /// Seconds since the Unix epoch.
    pub at_unix: u64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileSummary {
    pub name: String,
    pub stapm_w: u32,
    pub slow_w: u32,
    pub fast_w: u32,
    pub temp_c: u32,
    pub active: bool,
}

/// Writes one message as a JSON line.
pub fn write_message<T: Serialize>(w: &mut impl Write, msg: &T) -> io::Result<()> {
    let mut line = serde_json::to_vec(msg).map_err(io::Error::other)?;
    line.push(b'\n');
    w.write_all(&line)?;
    w.flush()
}

/// Reads one JSON line. `Ok(None)` on a clean end of stream.
pub fn read_message<T: DeserializeOwned>(r: &mut impl BufRead) -> io::Result<Option<T>> {
    let mut line = String::new();
    let n = r
        .by_ref()
        .take(MAX_MESSAGE_BYTES as u64 + 1)
        .read_line(&mut line)?;
    if n == 0 {
        return Ok(None);
    }
    if n > MAX_MESSAGE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "message too long",
        ));
    }
    serde_json::from_str(&line)
        .map(Some)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("daemon not running (no socket at {0}); start it with: systemctl enable --now tdpd")]
    NotRunning(PathBuf),
    #[error("permission denied on {0}; add yourself to the 'tdp' group and log in again")]
    PermissionDenied(PathBuf),
    #[error("daemon closed the connection without replying")]
    Closed,
    #[error("i/o error talking to the daemon: {0}")]
    Io(#[from] io::Error),
}

/// Sends one request and waits for the reply.
pub fn call(socket: &Path, req: &Request) -> Result<Response, ClientError> {
    let stream = UnixStream::connect(socket).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => {
            ClientError::NotRunning(socket.to_owned())
        }
        io::ErrorKind::PermissionDenied => ClientError::PermissionDenied(socket.to_owned()),
        _ => ClientError::Io(e),
    })?;
    stream.set_read_timeout(Some(CLIENT_TIMEOUT))?;
    stream.set_write_timeout(Some(CLIENT_TIMEOUT))?;
    write_message(&mut &stream, req)?;
    read_message(&mut BufReader::new(&stream))?.ok_or(ClientError::Closed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn history_reply_without_clock_parses() {
        // An older tdpd sends no clock or usage.
        let r: Response =
            serde_json::from_str(r#"{"type":"history","temp":[],"power":[]}"#).unwrap();
        let Response::History { clock, usage, .. } = r else {
            panic!("expected history");
        };
        assert!(clock.is_empty() && usage.is_empty());
    }

    #[test]
    fn history_reply_round_trips() {
        let r = Response::History {
            temp: vec![(4.0, 50.5), (2.0, 51.0)],
            power: vec![(5.0, 4.5)],
            clock: vec![(2.0, 2.1)],
            usage: vec![(2.0, 34.0)],
        };
        let json = serde_json::to_string(&r).unwrap();
        assert!(json.contains(r#""type":"history""#), "{json}");
        assert_eq!(serde_json::from_str::<Response>(&json).unwrap(), r);
        let req: Request = serde_json::from_str(r#"{"cmd":"history"}"#).unwrap();
        assert_eq!(req, Request::History);
    }

    #[test]
    fn request_wire_format() {
        let cases = [
            (Request::Status { info: false }, r#"{"cmd":"status"}"#),
            (
                Request::Status { info: true },
                r#"{"cmd":"status","info":true}"#,
            ),
            (Request::List, r#"{"cmd":"list"}"#),
            (
                Request::Set {
                    profile: "turbo".into(),
                },
                r#"{"cmd":"set","profile":"turbo"}"#,
            ),
            (Request::Auto, r#"{"cmd":"auto"}"#),
            (Request::Reapply, r#"{"cmd":"reapply"}"#),
            (Request::Reload, r#"{"cmd":"reload"}"#),
        ];
        for (req, json) in cases {
            assert_eq!(serde_json::to_string(&req).unwrap(), json);
            assert_eq!(serde_json::from_str::<Request>(json).unwrap(), req);
        }
    }

    #[test]
    fn rejects_raw_wattage_requests() {
        for bad in [
            r#"{"cmd":"set","stapm_w":40}"#,
            r#"{"cmd":"apply","args":["--stapm-limit=40000"]}"#,
        ] {
            assert!(serde_json::from_str::<Request>(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn framing_round_trip() {
        let resp = Response::Status(Status {
            mode: Mode::Manual,
            active_profile: "turbo".into(),
            on_ac: Some(true),
            cpu_model: "AMD Ryzen 5 3500U".into(),
            cpu_class: CpuClass::U,
            dry_run: false,
            last_apply: Some(ApplyRecord {
                profile: "turbo".into(),
                reason: "manual".into(),
                at_unix: 1,
                error: None,
            }),
            info: None,
            apply_pending: false,
            info_error: Some("dry run".into()),
        });
        let mut buf = Vec::new();
        write_message(&mut buf, &resp).unwrap();
        write_message(
            &mut buf,
            &Response::Error {
                message: "x".into(),
            },
        )
        .unwrap();
        assert_eq!(buf.split(|b| *b == b'\n').count(), 3);
        let mut r = Cursor::new(buf);
        assert_eq!(read_message::<Response>(&mut r).unwrap(), Some(resp));
        assert!(matches!(
            read_message::<Response>(&mut r).unwrap(),
            Some(Response::Error { .. })
        ));
        assert_eq!(read_message::<Response>(&mut r).unwrap(), None);
    }

    #[test]
    fn rejects_oversized_and_garbage_lines() {
        let mut big = Cursor::new(vec![b'a'; MAX_MESSAGE_BYTES + 10]);
        assert!(read_message::<Request>(&mut big).is_err());
        let mut junk = Cursor::new(b"not json\n".to_vec());
        assert!(read_message::<Request>(&mut junk).is_err());
    }

    #[test]
    fn missing_socket_means_not_running() {
        let req = Request::Status { info: false };
        let err = call(Path::new("/nonexistent/tdpd.sock"), &req).unwrap_err();
        assert!(matches!(err, ClientError::NotRunning(_)), "{err}");
    }
}
