//! tdp-tray: StatusNotifierItem tray for tdpd. Polls the daemon and lets the
//! user pick a profile or return to auto mode.

use clap::Parser;
use ksni::MenuItem;
use ksni::blocking::TrayMethods;
use ksni::menu::{CheckmarkItem, RadioGroup, RadioItem, StandardItem};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tdp_core::ipc::{self, ProfileSummary, Request, Response, Status};
use tdp_core::mode::Mode;

const POLL: Duration = Duration::from_secs(5);
const ERROR_TTL: Duration = Duration::from_secs(15);

#[derive(Parser)]
#[command(version, about = "System tray for ryzen-tdp-manager")]
struct Args {
    /// Daemon socket.
    #[arg(long, default_value = tdp_core::DEFAULT_SOCKET_PATH)]
    socket: PathBuf,
}

/// What the tray currently shows.
#[derive(Debug, Clone, PartialEq)]
enum View {
    Running {
        status: Box<Status>,
        profiles: Vec<ProfileSummary>,
    },
    /// The daemon cannot be reached (not running, permission denied, ...).
    Unavailable(String),
}

impl View {
    fn fetch(socket: &std::path::Path) -> Self {
        let status = match ipc::call(socket, &Request::Status { info: false }) {
            Ok(Response::Status(s)) => s,
            Ok(Response::Error { message }) => return Self::Unavailable(message),
            Ok(_) => return Self::Unavailable("unexpected reply from daemon".into()),
            Err(e) => return Self::Unavailable(e.to_string()),
        };
        Self::fetch_profiles(socket, status)
    }

    fn fetch_profiles(socket: &std::path::Path, status: Status) -> Self {
        match ipc::call(socket, &Request::List) {
            Ok(Response::Profiles { profiles }) => Self::Running {
                status: Box::new(status),
                profiles,
            },
            Ok(Response::Error { message }) => Self::Unavailable(message),
            Ok(_) => Self::Unavailable("unexpected reply from daemon".into()),
            Err(e) => Self::Unavailable(e.to_string()),
        }
    }

    fn summary(&self) -> String {
        match self {
            Self::Running { status, .. } => {
                let power = match status.on_ac {
                    Some(true) => ", AC",
                    Some(false) => ", battery",
                    None => "",
                };
                format!("{} ({}{power})", status.active_profile, status.mode)
            }
            Self::Unavailable(_) => "Daemon unavailable".into(),
        }
    }
}

struct TdpTray {
    socket: PathBuf,
    view: View,
    /// Why the last menu action failed; cleared on success or after ERROR_TTL.
    error: Option<String>,
    error_at: Option<Instant>,
    /// Incremented on every menu action so an in-flight poll cannot overwrite it.
    action_seq: Arc<AtomicU64>,
}

impl TdpTray {
    /// Sends a request from a menu action, then refreshes the view.
    fn send(&mut self, req: Request) {
        match ipc::call(&self.socket, &req) {
            Ok(Response::Status(status)) => {
                self.error = None;
                self.error_at = None;
                self.view = View::fetch_profiles(&self.socket, status);
            }
            Ok(Response::Error { message }) => {
                log::warn!("{req:?} failed: {message}");
                self.error = Some(message);
                self.error_at = Some(Instant::now());
                self.view = View::fetch(&self.socket);
            }
            Ok(_) => {
                let message = "unexpected reply from daemon".to_string();
                log::warn!("{req:?} failed: {message}");
                self.error = Some(message);
                self.error_at = Some(Instant::now());
                self.view = View::fetch(&self.socket);
            }
            Err(e) => {
                let message = e.to_string();
                log::warn!("{req:?} failed: {message}");
                self.error = Some(message.clone());
                self.error_at = Some(Instant::now());
                self.view = View::Unavailable(message);
            }
        }
        self.action_seq.fetch_add(1, Ordering::AcqRel);
    }

    fn apply_poll(&mut self, started_seq: u64, view: View, now: Instant) {
        if self.action_seq.load(Ordering::Acquire) != started_seq {
            return;
        }
        self.view = view;
        if self
            .error_at
            .is_some_and(|at| now.duration_since(at) >= ERROR_TTL)
        {
            self.error = None;
            self.error_at = None;
        }
    }
}

fn label(text: impl Into<String>) -> MenuItem<TdpTray> {
    StandardItem {
        label: text.into(),
        enabled: false,
        ..Default::default()
    }
    .into()
}

impl ksni::Tray for TdpTray {
    fn id(&self) -> String {
        "ryzen-tdp-manager".into()
    }

    fn title(&self) -> String {
        format!("TDP: {}", self.view.summary())
    }

    fn icon_name(&self) -> String {
        match self.view {
            View::Running { .. } => "power-profile-balanced-symbolic",
            View::Unavailable(_) => "dialog-warning-symbolic",
        }
        .into()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        let description = match &self.view {
            View::Unavailable(e) => e.clone(),
            View::Running { status, .. } => status
                .last_apply
                .as_ref()
                .and_then(|a| a.error.clone())
                .map_or_else(String::new, |e| format!("Last apply failed: {e}")),
        };
        ksni::ToolTip {
            title: self.title(),
            description,
            ..Default::default()
        }
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let mut items = vec![label(self.view.summary())];
        let (status, profiles) = match &self.view {
            View::Unavailable(e) => {
                items.push(label(e.clone()));
                items.push(MenuItem::Separator);
                items.push(quit());
                return items;
            }
            View::Running { status, profiles } => (status, profiles),
        };
        if let Some(e) = &self.error {
            items.push(label(format!("Request failed: {e}")));
        }
        if let Some(e) = status.last_apply.as_ref().and_then(|a| a.error.as_ref()) {
            items.push(label(format!("Last apply failed: {e}")));
        }
        items.push(MenuItem::Separator);
        items.push(
            RadioGroup {
                selected: profiles.iter().position(|p| p.active).unwrap_or(0),
                select: Box::new(|this: &mut Self, i| {
                    let name = match &this.view {
                        View::Running { profiles, .. } => profiles.get(i).map(|p| p.name.clone()),
                        View::Unavailable(_) => None,
                    };
                    if let Some(profile) = name {
                        this.send(Request::Set { profile });
                    }
                }),
                options: profiles
                    .iter()
                    .map(|p| RadioItem {
                        label: format!(
                            "{}  ({}/{}/{} W, {} °C)",
                            p.name, p.stapm_w, p.slow_w, p.fast_w, p.temp_c
                        ),
                        ..Default::default()
                    })
                    .collect(),
            }
            .into(),
        );
        let auto = status.mode == Mode::Auto;
        let active = status.active_profile.clone();
        items.push(
            CheckmarkItem {
                label: "Auto (AC/battery)".into(),
                checked: auto,
                // Unchecking auto pins the profile that is active now.
                activate: Box::new(move |this: &mut Self| {
                    this.send(if auto {
                        Request::Set {
                            profile: active.clone(),
                        }
                    } else {
                        Request::Auto
                    })
                }),
                ..Default::default()
            }
            .into(),
        );
        items.push(MenuItem::Separator);
        items.push(quit());
        items
    }
}

fn quit() -> MenuItem<TdpTray> {
    StandardItem {
        label: "Quit".into(),
        icon_name: "application-exit".into(),
        activate: Box::new(|_| std::process::exit(0)),
        ..Default::default()
    }
    .into()
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let args = Args::parse();
    let action_seq = Arc::new(AtomicU64::new(0));
    let tray = TdpTray {
        view: View::fetch(&args.socket),
        socket: args.socket.clone(),
        error: None,
        error_at: None,
        action_seq: Arc::clone(&action_seq),
    };
    let handle = match tray.spawn() {
        Ok(h) => h,
        Err(e) => {
            log::error!("cannot create tray icon (is a StatusNotifierItem host running?): {e}");
            std::process::exit(1);
        }
    };
    loop {
        std::thread::sleep(POLL);
        let seq = action_seq.load(Ordering::Acquire);
        let view = View::fetch(&args.socket);
        if action_seq.load(Ordering::Acquire) != seq {
            continue;
        }
        let updated = handle.update(|t| t.apply_poll(seq, view, Instant::now()));
        if updated.is_none() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tdp_core::cpu::CpuClass;

    fn sample_status() -> Status {
        Status {
            mode: Mode::Auto,
            active_profile: "silent".into(),
            on_ac: Some(false),
            cpu_model: "AMD Ryzen 5 3500U".into(),
            cpu_class: CpuClass::U,
            dry_run: false,
            last_apply: None,
            info: None,
            apply_pending: false,
            info_error: None,
        }
    }

    fn labels(tray: &TdpTray) -> Vec<String> {
        ksni::Tray::menu(tray)
            .into_iter()
            .filter_map(|item| match item {
                MenuItem::Standard(s) => Some(s.label),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn summary_lines() {
        let v = View::Running {
            status: Box::new(sample_status()),
            profiles: vec![],
        };
        assert_eq!(v.summary(), "silent (auto, battery)");
        let denied = View::Unavailable("permission denied on /run/x".into());
        assert_eq!(denied.summary(), "Daemon unavailable");
    }

    #[test]
    fn rejected_request_keeps_running_view_and_shows_error() {
        let tray = TdpTray {
            socket: PathBuf::new(),
            view: View::Running {
                status: Box::new(sample_status()),
                profiles: vec![],
            },
            error: Some("unknown profile 'eco'".into()),
            error_at: None,
            action_seq: Arc::new(AtomicU64::new(0)),
        };
        let labels = labels(&tray);
        assert_eq!(labels[0], "silent (auto, battery)");
        assert!(
            labels.contains(&"Request failed: unknown profile 'eco'".to_string()),
            "{labels:?}"
        );
    }

    #[test]
    fn missing_daemon_is_unavailable_not_a_crash() {
        let v = View::fetch(std::path::Path::new("/nonexistent/tdpd.sock"));
        assert!(matches!(v, View::Unavailable(e) if e.contains("daemon not running")));
    }

    #[test]
    fn poll_ignores_stale_snapshot_after_action() {
        let mut turbo = sample_status();
        turbo.mode = Mode::Manual;
        turbo.active_profile = "turbo".into();
        let action_seq = Arc::new(AtomicU64::new(0));
        let mut tray = TdpTray {
            socket: PathBuf::new(),
            view: View::Running {
                status: Box::new(turbo),
                profiles: vec![],
            },
            error: None,
            error_at: None,
            action_seq: Arc::clone(&action_seq),
        };
        let silent_view = View::Running {
            status: Box::new(sample_status()),
            profiles: vec![],
        };
        action_seq.fetch_add(1, Ordering::AcqRel);
        tray.apply_poll(0, silent_view.clone(), Instant::now());
        assert_eq!(tray.view.summary(), "turbo (manual, battery)");

        tray.apply_poll(1, silent_view, Instant::now());
        assert_eq!(tray.view.summary(), "silent (auto, battery)");
    }

    #[test]
    fn poll_keeps_error_until_ttl() {
        let t0 = Instant::now();
        let mut tray = TdpTray {
            socket: PathBuf::new(),
            view: View::Running {
                status: Box::new(sample_status()),
                profiles: vec![],
            },
            error: Some("boom".into()),
            error_at: Some(t0),
            action_seq: Arc::new(AtomicU64::new(0)),
        };
        let view = tray.view.clone();
        tray.apply_poll(0, view.clone(), t0 + Duration::from_secs(5));
        assert_eq!(tray.error.as_deref(), Some("boom"));

        tray.apply_poll(0, view, t0 + ERROR_TTL);
        assert_eq!(tray.error, None);
        assert_eq!(tray.error_at, None);
    }

    #[test]
    fn send_reuses_status_and_updates_view() {
        use std::io::BufReader;
        use std::os::unix::net::UnixListener;
        use tdp_core::ipc::{read_message, write_message};

        let dir = std::env::temp_dir().join(format!("tdp-tray-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("tdpd.sock");
        let listener = UnixListener::bind(&sock).unwrap();

        let (req_tx, req_rx) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            for stream in listener.incoming().take(2) {
                let stream = stream.unwrap();
                let req: Request = read_message(&mut BufReader::new(&stream)).unwrap().unwrap();
                req_tx.send(req.clone()).unwrap();
                let resp = match req {
                    Request::Set { profile } => {
                        let mut s = sample_status();
                        s.mode = Mode::Manual;
                        s.active_profile = profile;
                        Response::Status(s)
                    }
                    Request::List => Response::Profiles {
                        profiles: vec![ProfileSummary {
                            name: "turbo".into(),
                            stapm_w: 25,
                            slow_w: 25,
                            fast_w: 30,
                            temp_c: 90,
                            active: true,
                        }],
                    },
                    other => panic!("unexpected request: {other:?}"),
                };
                write_message(&mut &stream, &resp).unwrap();
            }
        });

        let mut tray = TdpTray {
            socket: sock,
            view: View::Running {
                status: Box::new(sample_status()),
                profiles: vec![],
            },
            error: Some("old error".into()),
            error_at: Some(Instant::now()),
            action_seq: Arc::new(AtomicU64::new(0)),
        };

        tray.send(Request::Set {
            profile: "turbo".into(),
        });
        server.join().unwrap();

        let seen: Vec<Request> = req_rx.try_iter().collect();
        assert_eq!(
            seen,
            vec![
                Request::Set {
                    profile: "turbo".into()
                },
                Request::List
            ]
        );
        assert_eq!(tray.error, None);
        assert_eq!(tray.error_at, None);
        assert_eq!(tray.action_seq.load(Ordering::Acquire), 1);
        assert_eq!(tray.view.summary(), "turbo (manual, battery)");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
