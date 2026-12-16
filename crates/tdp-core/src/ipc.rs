//! Newline-delimited JSON protocol between `tdpd` and its clients.
//!
//! Clients only name profiles from the root-owned config; there is no request
//! that carries raw wattages.

use crate::access::PowerAccess;
use crate::cpu::CpuClass;
use crate::cpufreq::{CpuCaps, Setting};
use crate::mode::Mode;
use crate::ryzenadj::Info;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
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
    /// Persistent stream of tray state snapshots pushed whenever state changes.
    Subscribe,
}

// One reply per request; boxing Status would only add noise at every match.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    Status(Status),
    Profiles {
        profiles: Vec<ProfileSummary>,
    },
    Snapshot {
        status: Box<Status>,
        profiles: Vec<ProfileSummary>,
    },
    Error {
        message: String,
    },
    /// `(seconds ago, value)` pairs, oldest first: °C, watts, GHz,
    /// percent, iGPU percent, optional current iGPU clock in GHz, and
    /// discharging battery draw in watts. Older daemons omit newer fields.
    History {
        temp: Vec<(f32, f32)>,
        power: Vec<(f32, f32)>,
        #[serde(default)]
        clock: Vec<(f32, f32)>,
        #[serde(default)]
        usage: Vec<(f32, f32)>,
        #[serde(default)]
        gpu_usage: Vec<(f32, f32)>,
        #[serde(default)]
        gpu_clock_ghz: Option<f32>,
        #[serde(default)]
        battery_w: Vec<(f32, f32)>,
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
    /// "CPU Family" from `ryzenadj --info`, e.g. "Picasso".
    #[serde(default)]
    pub cpu_family: Option<String>,
    #[serde(default)]
    pub capabilities: Capabilities,
    /// The governor policy0 had when tdpd first started.
    #[serde(default)]
    pub stock_governor: Option<String>,
    /// The platform profile, energy preference and boost state the machine
    /// had when tdpd first started.
    #[serde(default)]
    pub stock_power_mode: Option<String>,
    #[serde(default)]
    pub stock_energy_pref: Option<String>,
    #[serde(default)]
    pub stock_boost: Option<bool>,
    /// Settings another power tool manages, with that tool's name.
    #[serde(default)]
    pub locks: BTreeMap<Setting, String>,
    /// `None` from older daemons.
    #[serde(default)]
    pub power_access: Option<PowerAccess>,
}

impl Status {
    /// Whether the last limits call worked; `None` before the first apply.
    pub fn limits_ok(&self) -> Option<bool> {
        self.last_apply.as_ref().map(|a| a.error.is_none())
    }

    /// The power limits are not applied for lack of access: Secure Boot
    /// blocks them, or the limits call failed without access.
    pub fn limits_unavailable(&self) -> bool {
        match self.power_access {
            Some(PowerAccess::SecureBoot) => true,
            Some(PowerAccess::Available) | None => false,
            Some(PowerAccess::NotSetUp | PowerAccess::RestartPending) => {
                self.limits_ok() == Some(false)
            }
        }
    }
}

/// Which of the new settings this machine can use.
// Independent yes/no facts, one per ryzenadj feature.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    #[serde(flatten)]
    pub cpu: CpuCaps,
    #[serde(default)]
    pub gfx_clock: bool,
    #[serde(default)]
    pub undervolt: bool,
    #[serde(default)]
    pub skin_temp: bool,
    #[serde(default)]
    pub apu_power: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyRecord {
    pub profile: String,
    /// What triggered it, e.g. "startup", "resume", "ac change".
    pub reason: String,
    /// Seconds since the Unix epoch.
    pub at_unix: u64,
    /// The power-limit ryzenadj call failed.
    pub error: Option<String>,
    /// The second ryzenadj call (graphics clock, undervolt, STT, APU power) failed.
    #[serde(default)]
    pub extra_error: Option<String>,
    /// CPU settings that could not be written.
    #[serde(default)]
    pub cpu_errors: Vec<String>,
    /// Settings skipped, e.g. "CPU governor: not offered".
    #[serde(default)]
    pub skipped: Vec<String>,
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
        // An older tdpd sends no clock, usage, gpu or battery fields.
        let r: Response =
            serde_json::from_str(r#"{"type":"history","temp":[],"power":[]}"#).unwrap();
        let Response::History {
            clock,
            usage,
            gpu_usage,
            gpu_clock_ghz,
            battery_w,
            ..
        } = r
        else {
            panic!("expected history");
        };
        assert!(
            clock.is_empty()
                && usage.is_empty()
                && gpu_usage.is_empty()
                && gpu_clock_ghz.is_none()
                && battery_w.is_empty()
        );
    }

    #[test]
    fn history_reply_round_trips() {
        let r = Response::History {
            temp: vec![(4.0, 50.5), (2.0, 51.0)],
            power: vec![(5.0, 4.5)],
            clock: vec![(2.0, 2.1)],
            usage: vec![(2.0, 34.0)],
            gpu_usage: vec![(2.0, 74.0)],
            gpu_clock_ghz: Some(1.5),
            battery_w: vec![(2.0, 18.4)],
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
            (Request::Subscribe, r#"{"cmd":"subscribe"}"#),
        ];
        for (req, json) in cases {
            assert_eq!(serde_json::to_string(&req).unwrap(), json);
            assert_eq!(serde_json::from_str::<Request>(json).unwrap(), req);
        }
    }

    #[test]
    fn snapshot_response_round_trips() {
        let resp = Response::Snapshot {
            status: Box::new(sample_status()),
            profiles: vec![ProfileSummary {
                name: "turbo".into(),
                stapm_w: 25,
                slow_w: 25,
                fast_w: 30,
                temp_c: 90,
                active: true,
            }],
        };
        let json = serde_json::to_string(&resp).unwrap();
        assert!(json.contains(r#""type":"snapshot""#), "{json}");
        assert_eq!(serde_json::from_str::<Response>(&json).unwrap(), resp);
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
    fn status_from_older_daemon_parses() {
        let json = r#"{"type":"status","mode":"auto","active_profile":"balanced","on_ac":true,
            "cpu_model":"AMD Ryzen 5 3500U","cpu_class":"u","dry_run":false,
            "last_apply":{"profile":"balanced","reason":"startup","at_unix":1,"error":null},
            "info":null,"info_error":null}"#;
        let Response::Status(s) = serde_json::from_str(json).unwrap() else {
            panic!("expected status");
        };
        assert_eq!(s.cpu_family, None);
        assert_eq!(s.capabilities, Capabilities::default());
        assert_eq!(s.stock_governor, None);
        assert!(s.locks.is_empty());
        assert_eq!(s.power_access, None);
        let a = s.last_apply.unwrap();
        assert_eq!(
            (a.extra_error, a.cpu_errors, a.skipped),
            (None, vec![], vec![])
        );
    }

    #[test]
    fn status_round_trips_with_locks() {
        let mut s = sample_status();
        s.locks.insert(Setting::Governor, "TLP".into());
        s.power_access = Some(PowerAccess::SecureBoot);
        s.capabilities.cpu.governors = vec!["schedutil".into()];
        s.capabilities.gfx_clock = true;
        let json = serde_json::to_string(&Response::Status(s.clone())).unwrap();
        assert!(json.contains(r#""locks":{"governor":"TLP"}"#), "{json}");
        assert!(json.contains(r#""governors":["schedutil"]"#), "{json}");
        assert_eq!(
            serde_json::from_str::<Response>(&json).unwrap(),
            Response::Status(s)
        );
    }

    #[test]
    fn limits_unavailable_rule() {
        let mut s = sample_status();
        let set = |s: &mut Status, a, err: Option<&str>| {
            s.power_access = a;
            s.last_apply.as_mut().unwrap().error = err.map(Into::into);
        };
        set(&mut s, Some(PowerAccess::SecureBoot), None);
        assert!(s.limits_unavailable());
        set(&mut s, Some(PowerAccess::NotSetUp), None);
        assert!(!s.limits_unavailable());
        assert_eq!(s.limits_ok(), Some(true));
        set(&mut s, Some(PowerAccess::NotSetUp), Some("boom"));
        assert!(s.limits_unavailable());
        assert_eq!(s.limits_ok(), Some(false));
        set(&mut s, Some(PowerAccess::RestartPending), Some("boom"));
        assert!(s.limits_unavailable());
        set(&mut s, Some(PowerAccess::Available), Some("boom"));
        assert!(!s.limits_unavailable(), "a plain failure, not access");
        set(&mut s, None, Some("boom"));
        assert!(!s.limits_unavailable());
        s.last_apply = None;
        assert_eq!(s.limits_ok(), None);
    }

    fn sample_status() -> Status {
        Status {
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
                ..Default::default()
            }),
            info: None,
            apply_pending: false,
            info_error: Some("dry run".into()),
            cpu_family: Some("Picasso".into()),
            capabilities: Capabilities::default(),
            stock_governor: None,
            stock_power_mode: None,
            stock_energy_pref: None,
            stock_boost: None,
            locks: BTreeMap::new(),
            power_access: None,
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
                ..Default::default()
            }),
            info: None,
            apply_pending: false,
            info_error: Some("dry run".into()),
            cpu_family: None,
            capabilities: Capabilities::default(),
            stock_governor: None,
            stock_power_mode: None,
            stock_energy_pref: None,
            stock_boost: None,
            locks: BTreeMap::new(),
            power_access: None,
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
