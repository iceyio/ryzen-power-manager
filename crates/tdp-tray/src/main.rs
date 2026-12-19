//! tdp-tray: `StatusNotifierItem` tray for tdpd. Polls the daemon and lets the
//! user pick a profile or return to auto mode.

mod icons;

use clap::Parser;
use icons::tray_pixmaps;
use ksni::MenuItem;
use ksni::blocking::TrayMethods;
use ksni::menu::{Disposition, RadioGroup, RadioItem, StandardItem};
use std::io::{self, BufReader};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};
use tdp_core::ipc::{self, ClientError, ProfileSummary, Request, Response, Status};
use tdp_core::mode::Mode;

const POLL: Duration = Duration::from_secs(5);
const ERROR_TTL: Duration = Duration::from_secs(15);

#[derive(Parser)]
#[command(version, about = "System tray for ryzen-power-manager")]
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
    /// Why the last menu action failed; cleared on success or after `ERROR_TTL`.
    error: Option<String>,
    error_at: Option<Instant>,
    /// Incremented on every menu action so an in-flight poll cannot overwrite it.
    action_seq: Arc<AtomicU64>,
    /// True while `error` is set, so the poll loop knows when an error needs expiring.
    has_error: Arc<AtomicBool>,
    /// Wakes the error-expiry thread when a transient error is recorded.
    error_notify: Option<Sender<()>>,
    /// tdp-gui next to this binary, when installed.
    gui: Option<PathBuf>,
}

impl TdpTray {
    fn set_error(&mut self, msg: Option<String>) {
        self.error_at = msg.as_ref().map(|_| Instant::now());
        self.has_error.store(msg.is_some(), Ordering::Release);
        if msg.is_some() {
            if let Some(tx) = &self.error_notify {
                let _ = tx.send(());
            }
        }
        self.error = msg;
    }

    /// Sends a request from a menu action, then refreshes the view.
    fn send(&mut self, req: &Request) {
        match ipc::call(&self.socket, req) {
            Ok(Response::Status(status)) => {
                self.set_error(None);
                match &mut self.view {
                    View::Running {
                        status: cur,
                        profiles,
                    } if !profiles.is_empty() => {
                        for p in profiles.iter_mut() {
                            p.active = p.name == status.active_profile;
                        }
                        **cur = status;
                    }
                    _ => {
                        self.view = View::fetch_profiles(&self.socket, status);
                    }
                }
            }
            Ok(Response::Error { message }) => {
                log::warn!("{req:?} failed: {message}");
                self.set_error(Some(message));
                self.view = View::fetch(&self.socket);
            }
            Ok(_) => {
                let message = "unexpected reply from daemon".to_string();
                log::warn!("{req:?} failed: {message}");
                self.set_error(Some(message));
                self.view = View::fetch(&self.socket);
            }
            Err(e) => {
                let message = e.to_string();
                log::warn!("{req:?} failed: {message}");
                self.set_error(Some(message.clone()));
                self.view = View::Unavailable(message);
            }
        }
        self.action_seq.fetch_add(1, Ordering::AcqRel);
    }

    /// Re-queries the daemon status and profile list immediately.
    fn refresh(&mut self) {
        self.view = View::fetch(&self.socket);
        if matches!(self.view, View::Running { .. }) {
            self.set_error(None);
        }
        self.action_seq.fetch_add(1, Ordering::AcqRel);
    }

    fn apply_poll(&mut self, started_seq: u64, view: View, now: Instant) {
        if self.action_seq.load(Ordering::Acquire) != started_seq {
            return;
        }
        self.view = view;
        self.expire_error(now);
    }

    fn expire_error(&mut self, now: Instant) {
        if self
            .error_at
            .is_some_and(|at| now.duration_since(at) >= ERROR_TTL)
        {
            self.set_error(None);
        }
    }

    fn has_issue(&self) -> bool {
        if self.error.is_some() {
            return true;
        }
        match &self.view {
            View::Unavailable(_) => true,
            View::Running { status, .. } => status
                .last_apply
                .as_ref()
                .and_then(|a| a.error.as_ref())
                .is_some(),
        }
    }
}

fn ordered_profiles(profiles: &[ProfileSummary]) -> Vec<&ProfileSummary> {
    let mut ordered: Vec<&ProfileSummary> = profiles.iter().collect();
    ordered.sort_by(|a, b| {
        (a.stapm_w, a.slow_w, a.fast_w, a.name.as_str()).cmp(&(
            b.stapm_w,
            b.slow_w,
            b.fast_w,
            b.name.as_str(),
        ))
    });
    ordered
}

/// Escapes `_` as `__` so `com.canonical.dbusmenu` does not treat underscores as mnemonics.
fn escape_mnemonic(text: &str) -> String {
    text.replace('_', "__")
}

/// Formats a profile slug into a human-friendly title while keeping uppercase acronyms intact.
fn display_profile_name(name: &str) -> String {
    let mut words = Vec::new();
    for part in name.split(['_', '-', ' ']).filter(|s| !s.is_empty()) {
        if part.chars().all(|c| !c.is_alphabetic() || c.is_uppercase()) {
            words.push(part.to_string());
        } else {
            let mut chars = part.chars();
            if let Some(first) = chars.next() {
                let mut w = String::new();
                for u in first.to_uppercase() {
                    w.push(u);
                }
                w.push_str(&chars.as_str().to_lowercase());
                words.push(w);
            }
        }
    }
    if words.is_empty() {
        name.to_string()
    } else {
        words.join(" ")
    }
}

/// Strips redundant integrated-GPU suffixes (e.g. `" w/ Radeon Vega Mobile Gfx"`).
fn short_cpu_model(model: &str) -> String {
    tdp_core::cpu::split_model(model).0.to_string()
}

/// Collapses whitespace/newlines to single spaces and truncates cleanly with an ellipsis.
fn single_line_truncate(text: &str, max_chars: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = collapsed.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        let trimmed: String = prefix
            .chars()
            .take(max_chars.saturating_sub(1))
            .collect::<String>()
            .trim_end()
            .to_string();
        format!("{trimmed}…")
    } else {
        prefix
    }
}

fn format_profile_label(p: &ProfileSummary) -> String {
    let title = display_profile_name(&p.name);
    let raw = if p.stapm_w == p.fast_w {
        format!("{title}  ·  {} W · {} °C", p.stapm_w, p.temp_c)
    } else {
        format!("{title}  ·  {}–{} W · {} °C", p.stapm_w, p.fast_w, p.temp_c)
    };
    escape_mnemonic(&raw)
}

fn format_mode_power(mode: Mode, on_ac: Option<bool>) -> String {
    let mode_str = match mode {
        Mode::Auto => "Auto",
        Mode::Manual => "Manual",
    };
    match on_ac {
        Some(true) => format!("{mode_str} · AC"),
        Some(false) => format!("{mode_str} · Battery"),
        None => mode_str.to_string(),
    }
}

fn alert_item(text: impl Into<String>) -> MenuItem<TdpTray> {
    StandardItem {
        label: escape_mnemonic(&text.into()),
        enabled: false,
        icon_name: "dialog-warning".into(),
        disposition: Disposition::Alert,
        ..Default::default()
    }
    .into()
}

impl ksni::Tray for TdpTray {
    const MENU_ON_ACTIVATE: bool = true;

    fn id(&self) -> String {
        "ryzen-power-manager".into()
    }

    fn category(&self) -> ksni::Category {
        ksni::Category::Hardware
    }

    fn status(&self) -> ksni::Status {
        if self.has_issue() {
            ksni::Status::NeedsAttention
        } else {
            ksni::Status::Active
        }
    }

    fn title(&self) -> String {
        format!("Ryzen Power: {}", self.view.summary())
    }

    fn icon_name(&self) -> String {
        String::new()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        tray_pixmaps()
    }

    // Hosts show this instead of icon_pixmap while status is NeedsAttention;
    // left empty, the icon vanishes exactly when the daemon has a problem.
    fn attention_icon_pixmap(&self) -> Vec<ksni::Icon> {
        tray_pixmaps()
    }

    /// Keeps running without a tray host; ksni registers once one appears.
    fn watcher_offline(&self, reason: ksni::OfflineReason) -> bool {
        log::warn!("no tray host (StatusNotifierWatcher) yet, waiting for one: {reason:?}");
        true
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        let description = match &self.view {
            View::Unavailable(e) => {
                format!("Daemon unavailable: {}", single_line_truncate(e, 96))
            }
            View::Running { status, profiles } => {
                let mut lines = Vec::new();
                let name = display_profile_name(&status.active_profile);
                if let Some(p) = profiles.iter().find(|p| p.name == status.active_profile) {
                    lines.push(format!(
                        "{name} ({}/{}/{} W · {} °C)",
                        p.stapm_w, p.slow_w, p.fast_w, p.temp_c
                    ));
                } else {
                    lines.push(name);
                }
                lines.push(format!(
                    "Mode: {}",
                    format_mode_power(status.mode, status.on_ac)
                ));
                lines.push(short_cpu_model(&status.cpu_model));
                if status.dry_run {
                    lines.push("Dry run: yes".into());
                }
                if status.apply_pending {
                    lines.push("Applying profile…".into());
                }
                if let Some(e) = &self.error {
                    lines.push(format!("Request failed: {}", single_line_truncate(e, 72)));
                } else if let Some(e) = status.last_apply.as_ref().and_then(|a| a.error.as_ref()) {
                    lines.push(format!(
                        "Last apply failed: {}",
                        single_line_truncate(e, 72)
                    ));
                }
                lines.join("\n")
            }
        };
        ksni::ToolTip {
            title: "Ryzen Power Manager".into(),
            description,
            icon_pixmap: tray_pixmaps(),
            ..Default::default()
        }
    }

    #[expect(clippy::too_many_lines, reason = "one flat menu builder reads best")]
    fn menu(&self) -> Vec<MenuItem<Self>> {
        let (status, profiles) = match &self.view {
            View::Unavailable(e) => {
                return vec![
                    StandardItem {
                        label: "Daemon Unavailable".into(),
                        enabled: false,
                        icon_name: "dialog-warning".into(),
                        ..Default::default()
                    }
                    .into(),
                    StandardItem {
                        label: escape_mnemonic(&single_line_truncate(e, 72)),
                        enabled: false,
                        disposition: Disposition::Warning,
                        ..Default::default()
                    }
                    .into(),
                    MenuItem::Separator,
                    StandardItem {
                        label: "Retry Connection".into(),
                        icon_name: "view-refresh".into(),
                        activate: Box::new(|this: &mut Self| this.refresh()),
                        ..Default::default()
                    }
                    .into(),
                    MenuItem::Separator,
                ]
                .into_iter()
                .chain(self.settings_item())
                .chain([MenuItem::Separator, quit()])
                .collect();
            }
            View::Running { status, profiles } => (status, profiles),
        };

        let mut items: Vec<MenuItem<Self>> = Vec::new();

        if let Some(e) = &self.error {
            items.push(alert_item(format!(
                "Request failed: {}",
                single_line_truncate(e, 64)
            )));
        }
        if let Some(e) = status.last_apply.as_ref().and_then(|a| a.error.as_ref()) {
            items.push(alert_item(format!(
                "Last apply failed: {}",
                single_line_truncate(e, 64)
            )));
        }
        if !items.is_empty() {
            items.push(MenuItem::Separator);
        }

        let auto = status.mode == Mode::Auto;
        let ordered = ordered_profiles(profiles);
        if !ordered.is_empty() {
            items.push(
                RadioGroup {
                    selected: ordered.iter().position(|p| p.active).unwrap_or(0),
                    select: Box::new(|this: &mut Self, i| {
                        let name = match &this.view {
                            View::Running { status, profiles } if status.mode != Mode::Auto => {
                                ordered_profiles(profiles).get(i).map(|p| p.name.clone())
                            }
                            _ => None,
                        };
                        if let Some(profile) = name {
                            this.send(&Request::Set { profile });
                        }
                    }),
                    options: ordered
                        .iter()
                        .map(|p| RadioItem {
                            label: format_profile_label(p),
                            enabled: !auto,
                            ..Default::default()
                        })
                        .collect(),
                }
                .into(),
            );
            items.push(MenuItem::Separator);
        }

        let active = status.active_profile.clone();
        items.push(
            RadioGroup {
                selected: usize::from(!auto),
                select: Box::new(move |this: &mut Self, _| {
                    this.send(&if auto {
                        Request::Set {
                            profile: active.clone(),
                        }
                    } else {
                        Request::Auto
                    });
                }),
                options: vec![RadioItem {
                    label: "Auto (AC / Battery)".into(),
                    enabled: true,
                    ..Default::default()
                }],
            }
            .into(),
        );

        items.push(MenuItem::Separator);
        items.extend(self.settings_item());
        if self.gui.is_some() {
            items.push(MenuItem::Separator);
        }
        items.push(quit());
        items
    }
}

impl TdpTray {
    /// "Settings" opens tdp-gui, when it is installed.
    fn settings_item(&self) -> Option<MenuItem<Self>> {
        self.gui.as_ref()?;
        Some(
            StandardItem {
                label: "Settings".into(),
                icon_name: "preferences-system".into(),
                activate: Box::new(|this: &mut Self| {
                    let Some(gui) = this.gui.clone() else { return };
                    match std::process::Command::new(&gui).spawn() {
                        Ok(mut child) => {
                            // Reap the child when the window closes.
                            std::thread::spawn(move || child.wait());
                        }
                        Err(e) => {
                            let message = format!("cannot start {}: {e}", gui.display());
                            log::warn!("{message}");
                            this.set_error(Some(message));
                        }
                    }
                }),
                ..Default::default()
            }
            .into(),
        )
    }
}

fn quit() -> MenuItem<TdpTray> {
    StandardItem {
        label: "Quit".into(),
        icon_name: "application-exit".into(),
        activate: Box::new(|_| {
            tdp_core::process::stop_user_process("tdp-gui");
            std::process::exit(0);
        }),
        ..Default::default()
    }
    .into()
}

fn should_push_poll(
    seq: u64,
    last_seq: u64,
    view: &View,
    last_view: &View,
    has_error: bool,
) -> bool {
    seq != last_seq || view != last_view || has_error
}

#[derive(Debug, PartialEq, Eq)]
enum SubscribeOutcome {
    Unsupported,
    Disconnected(String),
    Closed,
}

fn connect_error(socket: &Path, err: io::Error) -> String {
    match err.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => {
            ClientError::NotRunning(socket.to_owned()).to_string()
        }
        io::ErrorKind::PermissionDenied => {
            ClientError::PermissionDenied(socket.to_owned()).to_string()
        }
        _ => ClientError::Io(err).to_string(),
    }
}

fn subscribe_session(
    socket: &Path,
    action_seq: &AtomicU64,
    has_error: &AtomicBool,
    last_seq: &mut u64,
    last_view: &mut View,
    push: &mut impl FnMut(u64, View) -> bool,
) -> SubscribeOutcome {
    let stream = match UnixStream::connect(socket) {
        Ok(s) => s,
        Err(e) => return SubscribeOutcome::Disconnected(connect_error(socket, e)),
    };
    if let Err(e) = stream.set_write_timeout(Some(Duration::from_secs(5))) {
        return SubscribeOutcome::Disconnected(e.to_string());
    }
    if let Err(e) = ipc::write_message(&mut &stream, &Request::Subscribe) {
        return SubscribeOutcome::Disconnected(e.to_string());
    }
    if let Err(e) = stream.set_read_timeout(None) {
        return SubscribeOutcome::Disconnected(e.to_string());
    }

    let mut reader = BufReader::new(&stream);
    loop {
        match ipc::read_message::<Response>(&mut reader) {
            Ok(Some(Response::Snapshot { status, profiles })) => {
                let seq = action_seq.load(Ordering::Acquire);
                let view = View::Running { status, profiles };
                if should_push_poll(
                    seq,
                    *last_seq,
                    &view,
                    last_view,
                    has_error.load(Ordering::Acquire),
                ) {
                    let next_view = view.clone();
                    if !push(seq, view) {
                        return SubscribeOutcome::Closed;
                    }
                    *last_seq = seq;
                    *last_view = next_view;
                }
            }
            Ok(Some(Response::Error { message })) if message.starts_with("bad request") => {
                return SubscribeOutcome::Unsupported;
            }
            Ok(Some(Response::Error { message })) => {
                return SubscribeOutcome::Disconnected(message);
            }
            Ok(Some(_)) => {
                return SubscribeOutcome::Disconnected("unexpected reply from daemon".into());
            }
            Ok(None) => return SubscribeOutcome::Disconnected(ClientError::Closed.to_string()),
            Err(e) => return SubscribeOutcome::Disconnected(e.to_string()),
        }
    }
}

fn legacy_poll_loop(
    socket: &Path,
    handle: &ksni::blocking::Handle<TdpTray>,
    action_seq: &AtomicU64,
    has_error: &AtomicBool,
    mut last_seq: u64,
    mut last_view: View,
) {
    loop {
        std::thread::sleep(POLL);
        let seq = action_seq.load(Ordering::Acquire);
        let view = View::fetch(socket);
        if action_seq.load(Ordering::Acquire) != seq {
            continue;
        }
        if !should_push_poll(
            seq,
            last_seq,
            &view,
            &last_view,
            has_error.load(Ordering::Acquire),
        ) {
            continue;
        }
        let next_view = view.clone();
        if handle
            .update(|t| t.apply_poll(seq, view, Instant::now()))
            .is_none()
        {
            break;
        }
        last_seq = seq;
        last_view = next_view;
    }
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let args = Args::parse();
    let _lock = if args.socket == std::path::Path::new(tdp_core::DEFAULT_SOCKET_PATH) {
        match tdp_core::process::try_lock_instance("tdp-tray") {
            Ok(Some(file)) => Some(file),
            Ok(None) => {
                log::info!("tdp-tray is already running");
                return;
            }
            Err(e) => {
                log::warn!("cannot acquire tdp-tray lock: {e}");
                None
            }
        }
    } else {
        None
    };
    let action_seq = Arc::new(AtomicU64::new(0));
    let has_error = Arc::new(AtomicBool::new(false));
    let (err_tx, err_rx) = std::sync::mpsc::channel();
    let initial_view = View::fetch(&args.socket);
    let last_view = initial_view.clone();
    let last_seq = 0;
    let tray = TdpTray {
        view: initial_view,
        socket: args.socket.clone(),
        error: None,
        error_at: None,
        action_seq: Arc::clone(&action_seq),
        has_error: Arc::clone(&has_error),
        error_notify: Some(err_tx),
        gui: std::env::current_exe()
            .ok()
            .and_then(|exe| Some(exe.parent()?.join("tdp-gui")))
            .filter(|p| p.exists()),
    };
    // At login the panel that hosts tray icons may start after us; wait for it
    // instead of exiting.
    let handle = match tray.assume_sni_available(true).spawn() {
        Ok(h) => h,
        Err(e) => {
            log::error!("cannot create tray icon (is a StatusNotifierItem host running?): {e}");
            std::process::exit(1);
        }
    };
    let err_handle = handle.clone();
    std::thread::spawn(move || {
        while err_rx.recv().is_ok() {
            while err_rx.recv_timeout(ERROR_TTL).is_ok() {}
            if err_handle
                .update(|t| t.expire_error(Instant::now()))
                .is_none()
            {
                break;
            }
        }
    });
    run_subscribe_loop(
        &args.socket,
        &handle,
        &action_seq,
        &has_error,
        last_seq,
        last_view,
    );
}

fn run_subscribe_loop(
    socket: &Path,
    handle: &ksni::blocking::Handle<TdpTray>,
    action_seq: &AtomicU64,
    has_error: &AtomicBool,
    mut last_seq: u64,
    mut last_view: View,
) {
    loop {
        let mut push = |seq: u64, view: View| {
            handle
                .update(|t| t.apply_poll(seq, view, Instant::now()))
                .is_some()
        };
        match subscribe_session(
            socket,
            action_seq,
            has_error,
            &mut last_seq,
            &mut last_view,
            &mut push,
        ) {
            SubscribeOutcome::Closed => break,
            SubscribeOutcome::Unsupported => {
                log::info!("daemon does not support subscribe; falling back to polling");
                legacy_poll_loop(socket, handle, action_seq, has_error, last_seq, last_view);
                break;
            }
            SubscribeOutcome::Disconnected(msg) => {
                let view = View::Unavailable(msg);
                let seq = action_seq.load(Ordering::Acquire);
                if should_push_poll(
                    seq,
                    last_seq,
                    &view,
                    &last_view,
                    has_error.load(Ordering::Acquire),
                ) {
                    let next_view = view.clone();
                    if !push(seq, view) {
                        break;
                    }
                    last_seq = seq;
                    last_view = next_view;
                }
                std::thread::sleep(POLL);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tdp_core::cpu::CpuClass;
    use tdp_core::ipc::ApplyRecord;

    fn sample_status() -> Status {
        Status {
            mode: Mode::Auto,
            active_profile: "silent".into(),
            on_ac: Some(false),
            cpu_model: "AMD Ryzen 5 PRO 3500U w/ Radeon Vega Mobile Gfx".into(),
            cpu_class: CpuClass::U,
            dry_run: false,
            last_apply: None,
            info: None,
            apply_pending: false,
            info_error: None,
            cpu_family: None,
            capabilities: tdp_core::ipc::Capabilities::default(),
            stock_governor: None,
            stock_power_mode: None,
            stock_energy_pref: None,
            stock_boost: None,
            locks: std::collections::BTreeMap::new(),
            power_access: None,
        }
    }

    fn sample_profiles() -> Vec<ProfileSummary> {
        // Deliberately unsorted to verify wattage ordering.
        vec![
            ProfileSummary {
                name: "turbo".into(),
                stapm_w: 25,
                slow_w: 25,
                fast_w: 30,
                temp_c: 90,
                active: false,
            },
            ProfileSummary {
                name: "silent".into(),
                stapm_w: 8,
                slow_w: 8,
                fast_w: 10,
                temp_c: 80,
                active: true,
            },
            ProfileSummary {
                name: "balanced".into(),
                stapm_w: 15,
                slow_w: 15,
                fast_w: 20,
                temp_c: 90,
                active: false,
            },
            ProfileSummary {
                name: "performance".into(),
                stapm_w: 20,
                slow_w: 22,
                fast_w: 25,
                temp_c: 90,
                active: false,
            },
        ]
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

    fn tray_with(view: View) -> TdpTray {
        TdpTray {
            socket: PathBuf::new(),
            view,
            error: None,
            error_at: None,
            action_seq: Arc::new(AtomicU64::new(0)),
            has_error: Arc::new(AtomicBool::new(false)),
            error_notify: None,
            gui: None,
        }
    }

    #[test]
    fn settings_item_only_when_gui_installed() {
        let running = View::Running {
            status: Box::new(sample_status()),
            profiles: sample_profiles(),
        };
        for view in [running, View::Unavailable("down".into())] {
            let mut tray = tray_with(view);
            assert!(!labels(&tray).contains(&"Settings".to_string()));
            tray.gui = Some("/usr/bin/tdp-gui".into());
            let l = labels(&tray);
            let at = l
                .iter()
                .position(|x| x == "Settings")
                .expect("Settings item");
            assert_eq!(l[at + 1], "Quit");
        }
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
    fn formatting_helpers_handle_underscores_cpu_suffix_and_truncation() {
        assert_eq!(escape_mnemonic("my_profile_1"), "my__profile__1");
        assert_eq!(display_profile_name("silent"), "Silent");
        assert_eq!(display_profile_name("ultra_quiet"), "Ultra Quiet");
        assert_eq!(display_profile_name("OC_boost"), "OC Boost");
        assert_eq!(
            short_cpu_model("AMD Ryzen 5 PRO 3500U w/ Radeon Vega Mobile Gfx"),
            "AMD Ryzen 5 PRO 3500U"
        );
        assert_eq!(
            short_cpu_model("AMD Ryzen 7 4800H with Radeon Graphics"),
            "AMD Ryzen 7 4800H"
        );
        assert_eq!(
            single_line_truncate("line one\n  line two   extra", 16),
            "line one line t…"
        );
        assert_eq!(single_line_truncate("short", 16), "short");
    }

    #[test]
    fn radio_group_sorts_profiles_by_wattage_and_selects_matching_profile() {
        use std::io::BufReader;
        use std::os::unix::net::UnixListener;
        use tdp_core::ipc::{read_message, write_message};

        let dir = std::env::temp_dir().join(format!("tdp-tray-sort-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("tdpd.sock");
        let listener = UnixListener::bind(&sock).unwrap();

        let (req_tx, req_rx) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            for stream in listener.incoming().take(1) {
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
                    other => panic!("unexpected request: {other:?}"),
                };
                write_message(&mut &stream, &resp).unwrap();
            }
        });

        let mut manual = sample_status();
        manual.mode = Mode::Manual;
        let mut tray = TdpTray {
            socket: sock,
            view: View::Running {
                status: Box::new(manual),
                profiles: sample_profiles(),
            },
            error: None,
            error_at: None,
            action_seq: Arc::new(AtomicU64::new(0)),
            has_error: Arc::new(AtomicBool::new(false)),
            error_notify: None,
            gui: None,
        };

        let menu = ksni::Tray::menu(&tray);
        let group = menu
            .into_iter()
            .find_map(|item| match item {
                MenuItem::RadioGroup(g) => Some(g),
                _ => None,
            })
            .expect("radio group present");

        assert_eq!(group.selected, 0);
        let option_labels: Vec<&str> = group.options.iter().map(|o| o.label.as_str()).collect();
        assert_eq!(
            option_labels,
            vec![
                "Silent  ·  8–10 W · 80 °C",
                "Balanced  ·  15–20 W · 90 °C",
                "Performance  ·  20–25 W · 90 °C",
                "Turbo  ·  25–30 W · 90 °C",
            ]
        );
        assert!(group.options.iter().all(|o| o.enabled));
        // Ensure RadioItems carry no icons that might obscure native radio bullets.
        assert!(
            group
                .options
                .iter()
                .all(|o| o.icon_name.is_empty() && o.icon_data.is_empty())
        );

        // Selecting index 2 must pick Performance (the 3rd sorted item), not Balanced.
        (group.select)(&mut tray, 2);
        server.join().unwrap();
        let seen: Vec<Request> = req_rx.try_iter().collect();
        assert_eq!(
            seen[0],
            Request::Set {
                profile: "performance".into()
            }
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn running_menu_and_metadata_structure() {
        let mut st = sample_status();
        st.last_apply = Some(ApplyRecord {
            profile: "silent".into(),
            reason: "ac change".into(),
            at_unix: 100,
            ..Default::default()
        });
        let mut tray = tray_with(View::Running {
            status: Box::new(st),
            profiles: sample_profiles(),
        });

        const { assert!(<TdpTray as ksni::Tray>::MENU_ON_ACTIVATE) };
        assert_eq!(ksni::Tray::icon_name(&tray), "");
        assert_eq!(ksni::Tray::icon_pixmap(&tray).len(), 3);
        assert_eq!(ksni::Tray::status(&tray), ksni::Status::Active);
        assert_eq!(ksni::Tray::category(&tray), ksni::Category::Hardware);

        let tip = ksni::Tray::tool_tip(&tray);
        assert_eq!(tip.title, "Ryzen Power Manager");
        assert!(tip.description.contains("Silent (8/8/10 W · 80 °C)"));
        assert!(tip.description.contains("Mode: Auto · Battery"));
        assert!(tip.description.contains("AMD Ryzen 5 PRO 3500U"));
        assert_eq!(tip.icon_pixmap.len(), 3);

        // In Auto mode: no header/CPU/Reapply/Details items; profile radios disabled; Auto radio selected.
        let menu = ksni::Tray::menu(&tray);
        assert_eq!(menu.len(), 5);
        assert!(!menu.iter().any(|item| {
            matches!(item, MenuItem::Standard(s) if s.label != "Quit")
                || matches!(item, MenuItem::SubMenu(_))
                || matches!(item, MenuItem::Checkmark(_))
        }));

        let groups: Vec<_> = menu
            .into_iter()
            .filter_map(|item| match item {
                MenuItem::RadioGroup(g) => Some(g),
                _ => None,
            })
            .collect();
        assert_eq!(groups.len(), 2);
        let (profiles_group, auto_group) = (&groups[0], &groups[1]);
        assert_eq!(profiles_group.options.len(), 4);
        assert!(profiles_group.options.iter().all(|o| !o.enabled));
        // Clicking a disabled profile radio in Auto mode must be a no-op (no socket call / seq bump).
        (profiles_group.select)(&mut tray, 1);
        assert_eq!(tray.action_seq.load(Ordering::Acquire), 0);

        assert_eq!(auto_group.selected, 0);
        assert_eq!(auto_group.options.len(), 1);
        assert_eq!(auto_group.options[0].label, "Auto (AC / Battery)");
        assert!(auto_group.options[0].enabled);

        // In Manual mode: profile radios are enabled and Auto radio is unselected (selected == 1).
        let mut manual = sample_status();
        manual.mode = Mode::Manual;
        let manual_tray = tray_with(View::Running {
            status: Box::new(manual),
            profiles: sample_profiles(),
        });
        let manual_groups: Vec<_> = ksni::Tray::menu(&manual_tray)
            .into_iter()
            .filter_map(|item| match item {
                MenuItem::RadioGroup(g) => Some(g),
                _ => None,
            })
            .collect();
        assert_eq!(manual_groups.len(), 2);
        assert!(manual_groups[0].options.iter().all(|o| o.enabled));
        assert_eq!(manual_groups[1].selected, 1);
        assert_eq!(manual_groups[1].options[0].label, "Auto (AC / Battery)");
    }

    #[test]
    fn auto_radio_toggles_between_manual_pin_and_auto() {
        use std::io::BufReader;
        use std::os::unix::net::UnixListener;
        use tdp_core::ipc::{read_message, write_message};

        let dir = std::env::temp_dir().join(format!("tdp-tray-auto-{}", std::process::id()));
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
                    Request::Auto => {
                        let mut s = sample_status();
                        s.mode = Mode::Auto;
                        Response::Status(s)
                    }
                    other => panic!("unexpected request: {other:?}"),
                };
                write_message(&mut &stream, &resp).unwrap();
            }
        });

        let mut tray = TdpTray {
            socket: sock,
            view: View::Running {
                status: Box::new(sample_status()),
                profiles: sample_profiles(),
            },
            error: None,
            error_at: None,
            action_seq: Arc::new(AtomicU64::new(0)),
            has_error: Arc::new(AtomicBool::new(false)),
            error_notify: None,
            gui: None,
        };

        // 1) Auto -> Manual (pins currently active profile "silent").
        let auto_group = ksni::Tray::menu(&tray)
            .into_iter()
            .filter_map(|item| match item {
                MenuItem::RadioGroup(g) => Some(g),
                _ => None,
            })
            .nth(1)
            .unwrap();
        (auto_group.select)(&mut tray, 0);

        // 2) Manual -> Auto.
        let auto_group = ksni::Tray::menu(&tray)
            .into_iter()
            .filter_map(|item| match item {
                MenuItem::RadioGroup(g) => Some(g),
                _ => None,
            })
            .nth(1)
            .unwrap();
        (auto_group.select)(&mut tray, 0);

        server.join().unwrap();
        let seen: Vec<Request> = req_rx.try_iter().collect();
        assert_eq!(
            seen,
            vec![
                Request::Set {
                    profile: "silent".into()
                },
                Request::Auto,
            ]
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn unavailable_menu_shows_warning_and_retry() {
        let tray = tray_with(View::Unavailable(
            "daemon not running\n(check systemd)".into(),
        ));
        assert_eq!(ksni::Tray::status(&tray), ksni::Status::NeedsAttention);
        // Hosts draw the attention icon in this state; without one the tray goes blank.
        assert!(!ksni::Tray::attention_icon_pixmap(&tray).is_empty());

        let std_items: Vec<_> = ksni::Tray::menu(&tray)
            .into_iter()
            .filter_map(|item| match item {
                MenuItem::Standard(s) => Some(s),
                _ => None,
            })
            .collect();
        assert_eq!(std_items[0].label, "Daemon Unavailable");
        assert_eq!(std_items[0].icon_name, "dialog-warning");
        assert_eq!(std_items[1].label, "daemon not running (check systemd)");
        assert_eq!(std_items[1].disposition, Disposition::Warning);
        assert_eq!(std_items[2].label, "Retry Connection");
        assert!(std_items[2].enabled);
        assert_eq!(std_items[3].label, "Quit");
    }

    #[test]
    fn rejected_request_keeps_running_view_and_shows_error() {
        let mut tray = tray_with(View::Running {
            status: Box::new(sample_status()),
            profiles: vec![],
        });
        tray.set_error(Some("unknown profile 'eco'".into()));
        assert_eq!(ksni::Tray::status(&tray), ksni::Status::NeedsAttention);
        let labels = labels(&tray);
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
            has_error: Arc::new(AtomicBool::new(false)),
            error_notify: None,
            gui: None,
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
            has_error: Arc::new(AtomicBool::new(true)),
            error_notify: None,
            gui: None,
        };
        let view = tray.view.clone();
        tray.apply_poll(0, view.clone(), t0 + Duration::from_secs(5));
        assert_eq!(tray.error.as_deref(), Some("boom"));
        assert!(tray.has_error.load(Ordering::Acquire));

        tray.apply_poll(0, view, t0 + ERROR_TTL);
        assert_eq!(tray.error, None);
        assert_eq!(tray.error_at, None);
        assert!(!tray.has_error.load(Ordering::Acquire));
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
            has_error: Arc::new(AtomicBool::new(true)),
            error_notify: None,
            gui: None,
        };

        tray.send(&Request::Set {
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
        assert!(!tray.has_error.load(Ordering::Acquire));
        assert_eq!(tray.action_seq.load(Ordering::Acquire), 1);
        assert_eq!(tray.view.summary(), "turbo (manual, battery)");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn poll_update_skipped_when_unchanged() {
        let a = View::Running {
            status: Box::new(sample_status()),
            profiles: sample_profiles(),
        };
        let mut changed_status = sample_status();
        changed_status.active_profile = "turbo".into();
        let b = View::Running {
            status: Box::new(changed_status),
            profiles: sample_profiles(),
        };
        assert!(!should_push_poll(0, 0, &a, &a, false));
        assert!(should_push_poll(0, 0, &b, &a, false));
        assert!(should_push_poll(1, 0, &a, &a, false));
        assert!(should_push_poll(0, 0, &a, &a, true));
    }

    #[test]
    fn subscribe_receives_snapshots_and_detects_disconnect() {
        use std::os::unix::net::UnixListener;
        use tdp_core::ipc::{read_message, write_message};

        let dir = std::env::temp_dir().join(format!("tdp-tray-sub-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("tdpd.sock");
        let listener = UnixListener::bind(&sock).unwrap();

        let server = std::thread::spawn(move || {
            let stream = listener.incoming().next().unwrap().unwrap();
            let req: Request = read_message(&mut BufReader::new(&stream)).unwrap().unwrap();
            assert_eq!(req, Request::Subscribe);

            let s1 = sample_status();
            write_message(
                &mut &stream,
                &Response::Snapshot {
                    status: Box::new(s1),
                    profiles: sample_profiles(),
                },
            )
            .unwrap();

            let mut s2 = sample_status();
            s2.mode = Mode::Manual;
            s2.active_profile = "turbo".into();
            write_message(
                &mut &stream,
                &Response::Snapshot {
                    status: Box::new(s2),
                    profiles: sample_profiles(),
                },
            )
            .unwrap();
        });

        let action_seq = AtomicU64::new(0);
        let has_error = AtomicBool::new(false);
        let mut last_seq = 0;
        let mut last_view = View::Unavailable("init".into());
        let mut seen = Vec::new();
        let outcome = subscribe_session(
            &sock,
            &action_seq,
            &has_error,
            &mut last_seq,
            &mut last_view,
            &mut |_, view| {
                seen.push(view.summary());
                true
            },
        );
        server.join().unwrap();
        assert_eq!(
            seen,
            vec!["silent (auto, battery)", "turbo (manual, battery)"]
        );
        assert!(matches!(outcome, SubscribeOutcome::Disconnected(_)));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn subscribe_falls_back_on_bad_request() {
        use std::os::unix::net::UnixListener;
        use tdp_core::ipc::write_message;

        let dir = std::env::temp_dir().join(format!("tdp-tray-fallback-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("tdpd.sock");
        let listener = UnixListener::bind(&sock).unwrap();

        let server = std::thread::spawn(move || {
            let stream = listener.incoming().next().unwrap().unwrap();
            // Read the request first, as tdpd does: closing unread races the client's write.
            let mut line = String::new();
            std::io::BufRead::read_line(&mut BufReader::new(&stream), &mut line).unwrap();
            write_message(
                &mut &stream,
                &Response::Error {
                    message: "bad request: unknown variant `subscribe`".into(),
                },
            )
            .unwrap();
        });

        let action_seq = AtomicU64::new(0);
        let has_error = AtomicBool::new(false);
        let mut last_seq = 0;
        let mut last_view = View::Unavailable("init".into());
        let outcome = subscribe_session(
            &sock,
            &action_seq,
            &has_error,
            &mut last_seq,
            &mut last_view,
            &mut |_, _| true,
        );
        server.join().unwrap();
        assert_eq!(outcome, SubscribeOutcome::Unsupported);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn expire_error_clears_after_ttl() {
        let t0 = Instant::now();
        let mut tray = tray_with(View::Running {
            status: Box::new(sample_status()),
            profiles: vec![],
        });
        tray.set_error(Some("boom".into()));
        tray.error_at = Some(t0);

        tray.expire_error(t0 + Duration::from_secs(5));
        assert_eq!(tray.error.as_deref(), Some("boom"));
        assert!(tray.has_error.load(Ordering::Acquire));

        tray.expire_error(t0 + ERROR_TTL);
        assert_eq!(tray.error, None);
        assert!(!tray.has_error.load(Ordering::Acquire));
    }
}
