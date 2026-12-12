//! tdp-tray: StatusNotifierItem tray for tdpd. Polls the daemon and lets the
//! user pick a profile or return to auto mode.

use clap::Parser;
use ksni::MenuItem;
use ksni::blocking::TrayMethods;
use ksni::menu::{CheckmarkItem, RadioGroup, RadioItem, StandardItem};
use std::path::PathBuf;
use std::time::Duration;
use tdp_core::ipc::{self, ProfileSummary, Request, Response, Status};
use tdp_core::mode::Mode;

const POLL: Duration = Duration::from_secs(5);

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
        let call = |req| ipc::call(socket, &req).map_err(|e| e.to_string());
        match (call(Request::Status { info: false }), call(Request::List)) {
            (Ok(Response::Status(status)), Ok(Response::Profiles { profiles })) => Self::Running {
                status: Box::new(status),
                profiles,
            },
            (Err(e), _) | (_, Err(e)) => Self::Unavailable(e),
            (Ok(Response::Error { message }), _) | (_, Ok(Response::Error { message })) => {
                Self::Unavailable(message)
            }
            _ => Self::Unavailable("unexpected reply from daemon".into()),
        }
    }

    fn summary(&self) -> String {
        match self {
            Self::Running { status, .. } => {
                let mode = match status.mode {
                    Mode::Auto => "auto",
                    Mode::Manual => "manual",
                };
                let power = match status.on_ac {
                    Some(true) => ", AC",
                    Some(false) => ", battery",
                    None => "",
                };
                format!("{} ({mode}{power})", status.active_profile)
            }
            Self::Unavailable(_) => "Daemon unavailable".into(),
        }
    }
}

struct TdpTray {
    socket: PathBuf,
    view: View,
    /// Why the last menu action failed; cleared on the next poll.
    error: Option<String>,
}

impl TdpTray {
    /// Sends a request from a menu action, then refreshes the view.
    fn send(&mut self, req: Request) {
        let error = match ipc::call(&self.socket, &req) {
            Ok(Response::Error { message }) => Some(message),
            Err(e) => Some(e.to_string()),
            Ok(_) => None,
        };
        if let Some(e) = &error {
            log::warn!("{req:?} failed: {e}");
        }
        self.error = error;
        self.view = View::fetch(&self.socket);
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
    let tray = TdpTray {
        view: View::fetch(&args.socket),
        socket: args.socket.clone(),
        error: None,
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
        let view = View::fetch(&args.socket);
        let updated = handle.update(|t| {
            t.view = view;
            t.error = None;
        });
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
}
