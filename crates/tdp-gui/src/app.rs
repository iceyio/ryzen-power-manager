//! Window state and the update logic: draft edits, live readings, mode
//! changes and saving.

use crate::actions::{self, Cmd};
use crate::edit::{self, EditError, Field, Opt, Stock};
use crate::prefs::{self, Prefs, ThemePref};
use crate::save::{self, SaveOutcome};
use iced::futures::channel::oneshot;
use iced::theme::{Palette, palette};
use iced::{Color, Subscription, Task, Theme, keyboard, system, time, window};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tdp_core::config::{Config, Profile};
use tdp_core::cpu::CpuClass;
use tdp_core::cpufreq::Setting;
use tdp_core::envelope::Envelope;
use tdp_core::health::{self, Check, State};
use tdp_core::ipc::{Request, Response, Status, call};
use tdp_core::mode::Mode;
use tdp_core::sensors::{self as monitor, History};
use tdp_core::validate::validate_for_cpu;

pub const PINNED_MESSAGE: &str = "Used as the profile in manual mode";
pub const UNINSTALL_RUNNING: &str = "Wait for Uninstall to finish";
pub const SAVE_RUNNING: &str = "Wait for the save to finish";
pub const WINDOW_WIDTH: f32 = 920.0;
pub const WINDOW_HEIGHT: f32 = 760.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Status,
    Profiles,
    Settings,
    About,
}

/// The config file as last read from disk.
#[derive(Debug, Clone)]
pub struct Loaded {
    pub text: String,
    pub cfg: Config,
    pub env: Envelope,
}

pub fn load(path: &Path, class: CpuClass) -> Result<Loaded, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
    let cfg = Config::parse(&text).map_err(|e| e.to_string())?;
    let env = validate_for_cpu(&cfg, class).map_err(|e| e.to_string())?;
    Ok(Loaded { text, cfg, env })
}

#[expect(clippy::struct_excessive_bools, reason = "independent window flags")]
pub struct App {
    pub tab: Tab,
    pub prefs: Prefs,
    pub system_dark: bool,
    pub loaded: Result<Loaded, String>,
    /// Some only while it differs from the loaded config.
    pub draft: Option<Config>,
    pub selected: String,
    /// The profile editor's section tab; back to Power on each Select.
    pub section: Section,
    /// A value being typed into a slider row's box.
    pub value_edit: Option<ValueEdit>,
    /// Whether the tray starts at login; `None` until read.
    pub autostart: Option<bool>,
    /// The machine's stock CPU settings, from the first daemon status.
    pub stock: Stock,
    /// Whether `stock` came from the daemon yet.
    stock_known: bool,
    /// (old name, text field)
    pub renaming: Option<(String, String)>,
    pub status: Result<Status, String>,
    pub temp: History,
    pub power: History,
    pub clock: History,
    pub usage: History,
    pub gpu_usage: History,
    pub gpu_clock: Option<(Instant, f32)>,
    pub battery_w: History,
    /// The CPU's top clock in GHz, the clock gauge's maximum.
    pub max_clock_ghz: Option<f32>,
    /// The About tab's label and value rows.
    pub about: Vec<(&'static str, String)>,
    pub notice: Option<String>,
    pub saving: bool,
    pub confirm_close: bool,
    /// The graphs come from the daemon, which keeps recording while the
    /// window is closed. False when it is down or too old to keep history.
    pub daemon_history: bool,
    /// "Running", "Stopped" or "Failed"; "–" until known.
    pub service_state: String,
    /// The action whose command is running; the tiles wait for it.
    pub busy: Option<Action>,
    pub dialog: Option<Dialog>,
    /// The last action's result, shown inside the open dialog.
    pub dialog_notice: Option<String>,
    /// Like `daemon_history`, for clock and usage (older daemons lack them).
    daemon_cpu_history: bool,
    /// Like `daemon_history`, for iGPU usage/clock and battery draw.
    daemon_gpu_history: bool,
    daemon_battery_history: bool,
    prev_times: Option<monitor::CpuTimes>,
    prefs_path: Option<PathBuf>,
    k10temp: Option<PathBuf>,
    amd_gpu: Option<PathBuf>,
    /// A pinned profile that was renamed: pin the new name after saving.
    repin: Option<String>,
    /// Draft, selected profile and repin from before a Reset whose save is
    /// running; put back if that save does not go through.
    reset_undo: Option<(Option<Config>, String, Option<String>)>,
    class: CpuClass,
    config_path: PathBuf,
    close_id: Option<window::Id>,
    scale_override: Option<f32>,
}

/// The slider rows whose value can be typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueKey {
    Field(Field),
    Opt(Opt),
    MaxClock,
    Undervolt,
}

/// Text being typed into a value box.
#[derive(Debug, Clone, PartialEq)]
pub struct ValueEdit {
    pub key: ValueKey,
    pub text: String,
    /// The last keystroke.
    pub at: Instant,
}

/// How long typing stops before an out-of-range value snaps into range.
pub const TYPING_PAUSE: Duration = Duration::from_millis(1500);

/// The profile editor's section tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Power,
    Cpu,
    Graphics,
}

/// The daemon's graphs as `(seconds ago, value)` pairs.
#[derive(Debug, Clone, Default)]
pub struct Readings {
    pub temp: Vec<(f32, f32)>,
    pub power: Vec<(f32, f32)>,
    pub clock: Vec<(f32, f32)>,
    pub usage: Vec<(f32, f32)>,
    pub gpu_usage: Vec<(f32, f32)>,
    pub gpu_clock_ghz: Option<f32>,
    pub battery_w: Vec<(f32, f32)>,
}

/// The Settings tiles that run something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Repair,
    Restart,
    Uninstall,
    Redetect,
    Reset,
}

/// The dialog over the window. `None` inside means still loading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dialog {
    Repair(Option<Vec<(Check, State)>>),
    /// Asks before Repair adds iomem=relaxed; holds the Repair checks.
    AllowPowerLimits(Vec<(Check, State)>),
    Logs(Log),
    Uninstall,
    Reset,
}

/// The Logs dialog's content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Log {
    Loading,
    Unavailable,
    Text(String),
}

// A status reply arrives every couple of seconds; boxing it buys nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone)]
pub enum Message {
    Tab(Tab),
    SensorTick,
    StatusTick,
    Status(Result<Status, String>),
    History(Result<Readings, String>),
    ModeAuto,
    PickManual(String),
    Select(String),
    New,
    StartRename(String),
    RenameText(String),
    RenameCommit,
    /// Closes the dialog, or else cancels a rename.
    Escape,
    Delete(String),
    Reset,
    SetField(Field, u32),
    Section(Section),
    SetChoice(Setting, String),
    SetBoost(bool),
    SetMaxClock(u32),
    SetUndervolt(i32),
    SetOpt(Opt, Option<u32>),
    /// Text typed into a slider row's value box.
    ValueText(ValueKey, String),
    /// Enter in a value box.
    ValueCommit,
    SetAutostart(bool),
    AutostartState(Option<bool>),
    AutostartSet(Result<Option<bool>, String>),
    SetAc(String),
    SetBattery(String),
    SetLowBattery(Option<String>),
    SetLowPercent(u8),
    SetReapply(u64),
    SetDefaultMode(Mode),
    SetTheme(ThemePref),
    SetScale(u16),
    SystemTheme(iced::theme::Mode),
    Discard,
    Save,
    Saved(SaveOutcome),
    Reload,
    CloseRequested(window::Id),
    ConfirmClose(bool),
    Action(Action),
    ActionDone(Action, SaveOutcome),
    ShowLogs,
    Logs(Option<String>),
    /// How to remove `iomem=relaxed`, shown in the Uninstall dialog.
    UninstallNote(Option<String>),
    CopyLogs,
    ConfirmUninstall,
    ConfirmReset,
    Checked(Vec<(Check, State)>),
    Fix,
    /// Confirms the power limits fix in the `AllowPowerLimits` dialog.
    AllowPowerLimits,
    /// Fixes the other problems without the power limits fix.
    SkipPowerLimits,
    CloseDialog,
    ServiceState(&'static str),
    OpenSource,
}

/// The daemon request a mode control sends.
/// "Allow power limits?" offers Skip when Repair has more to fix.
pub fn skip_offered(checks: &[(Check, State)]) -> bool {
    health::problems(checks)
        .iter()
        .any(|c| *c != Check::PowerAccess)
}

pub fn mode_request(m: &Message) -> Option<Request> {
    match m {
        Message::ModeAuto => Some(Request::Auto),
        Message::PickManual(p) => Some(Request::Set { profile: p.clone() }),
        _ => None,
    }
}

/// The rename field's widget id, so it can take focus.
pub const RENAME_ID: &str = "rename";

/// Esc closes a dialog or cancels a rename. The focused text field captures
/// Esc, so this looks at captured events too.
#[expect(
    clippy::needless_pass_by_value,
    reason = "event::listen_with fixes the signature"
)]
fn escape_pressed(
    event: iced::Event,
    _status: iced::event::Status,
    _window: window::Id,
) -> Option<Message> {
    match event {
        iced::Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Named(keyboard::key::Named::Escape),
            ..
        }) => Some(Message::Escape),
        _ => None,
    }
}

/// Pins a renamed profile again once the save went through.
pub fn after_save(outcome: &SaveOutcome, repin: Option<String>) -> Option<Request> {
    (*outcome == SaveOutcome::Saved)
        .then_some(repin)
        .flatten()
        .map(|profile| Request::Set { profile })
}

/// Runs blocking work on its own thread so the window stays responsive.
/// The thread starts only when the task runs, so a dropped task runs nothing.
async fn off_thread<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = oneshot::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.await.expect("worker thread finished without a result")
}

fn daemon(req: &Request) -> Result<Status, String> {
    match call(Path::new(tdp_core::DEFAULT_SOCKET_PATH), req) {
        Ok(Response::Status(s)) => Ok(s),
        Ok(Response::Error { message }) => Err(message),
        Ok(_) => Err("unexpected reply from the daemon".into()),
        Err(e) => Err(e.to_string()),
    }
}

fn daemon_history() -> Result<Readings, String> {
    match call(Path::new(tdp_core::DEFAULT_SOCKET_PATH), &Request::History) {
        Ok(Response::History {
            temp,
            power,
            clock,
            usage,
            gpu_usage,
            gpu_clock_ghz,
            battery_w,
        }) => Ok(Readings {
            temp,
            power,
            clock,
            usage,
            gpu_usage,
            gpu_clock_ghz,
            battery_w,
        }),
        Ok(Response::Error { message }) => Err(message),
        Ok(_) => Err("unexpected reply from the daemon".into()),
        Err(e) => Err(e.to_string()),
    }
}

fn ask_daemon(req: Request, reply: fn(Result<Status, String>) -> Message) -> Task<Message> {
    Task::perform(off_thread(move || daemon(&req)), reply)
}

fn set_autostart(on: bool) -> Task<Message> {
    Task::perform(
        off_thread(move || actions::set_autostart(on).map(|()| actions::read_autostart())),
        Message::AutostartSet,
    )
}

fn read_service_state() -> Task<Message> {
    Task::perform(
        off_thread(actions::read_service_state),
        Message::ServiceState,
    )
}

/// Best effort: without a browser handler there is nothing to report.
fn open_source() {
    let _ = std::process::Command::new("xdg-open")
        .arg(crate::about::SOURCE_URL)
        .spawn();
}

fn hex([r, g, b]: [u8; 3]) -> Color {
    Color::from_rgb8(r, g, b)
}

fn first_profile(cfg: &Config) -> String {
    let p = &cfg.profiles;
    if p.contains_key("balanced") {
        "balanced".into()
    } else {
        p.keys().next().cloned().unwrap_or_default()
    }
}

impl App {
    fn new(
        loaded: Result<Loaded, String>,
        prefs_path: Option<PathBuf>,
        k10temp: Option<PathBuf>,
        amd_gpu: Option<PathBuf>,
        class: CpuClass,
    ) -> Self {
        let prefs = prefs_path.as_deref().map(prefs::load).unwrap_or_default();
        let selected = loaded
            .as_ref()
            .map(|l| first_profile(&l.cfg))
            .unwrap_or_default();
        Self {
            tab: Tab::Status,
            prefs,
            system_dark: false,
            loaded,
            draft: None,
            selected,
            section: Section::Power,
            value_edit: None,
            autostart: None,
            stock: Stock::default(),
            stock_known: false,
            renaming: None,
            status: Err("Connecting to the daemon".into()),
            temp: History::new(monitor::TEMP_SAMPLES),
            power: History::new(monitor::POWER_SAMPLES),
            clock: History::new(monitor::CLOCK_SAMPLES),
            usage: History::new(monitor::USAGE_SAMPLES),
            gpu_usage: History::new(monitor::GPU_SAMPLES),
            gpu_clock: None,
            battery_w: History::new(monitor::BATTERY_SAMPLES),
            max_clock_ghz: monitor::max_clock_ghz(Path::new(monitor::CPU_ROOT)),
            about: Vec::new(),
            notice: None,
            saving: false,
            confirm_close: false,
            daemon_history: false,
            service_state: "–".into(),
            busy: None,
            dialog: None,
            dialog_notice: None,
            daemon_cpu_history: false,
            daemon_gpu_history: false,
            daemon_battery_history: false,
            prev_times: None,
            prefs_path,
            k10temp,
            amd_gpu,
            repin: None,
            reset_undo: None,
            class,
            config_path: PathBuf::from(tdp_core::DEFAULT_CONFIG_PATH),
            close_id: None,
            scale_override: None,
        }
    }

    #[cfg(test)]
    fn for_test(loaded: Loaded, prefs_path: PathBuf) -> Self {
        Self::new(Ok(loaded), Some(prefs_path), None, None, CpuClass::U)
    }

    pub fn boot() -> (Self, Task<Message>) {
        actions::ensure_tray();
        let cpu = tdp_core::cpu::detect().ok();
        let class = cpu.as_ref().map_or(CpuClass::Unknown, |c| c.class);
        let prefs_path = prefs::prefs_path(
            std::env::var_os("XDG_CONFIG_HOME").as_deref(),
            std::env::var_os("HOME").as_deref(),
        );
        let k10temp = monitor::find_k10temp(Path::new(monitor::HWMON_ROOT));
        let amd_gpu = monitor::find_amd_gpu(Path::new(monitor::DRM_ROOT));
        let loaded = load(Path::new(tdp_core::DEFAULT_CONFIG_PATH), class);
        let mut app = Self::new(loaded, prefs_path, k10temp, amd_gpu, class);
        app.scale_override = std::env::var("TDP_GUI_SCALE")
            .ok()
            .as_deref()
            .and_then(prefs::parse_scale_env);
        app.refresh_about(cpu.as_ref());
        let start = Task::batch([
            system::theme().map(Message::SystemTheme),
            Task::done(Message::StatusTick),
            Task::done(Message::SensorTick),
        ]);
        (app, start)
    }

    /// Re-reads the About rows; the power range comes from the loaded envelope.
    fn refresh_about(&mut self, cpu: Option<&tdp_core::cpu::Cpu>) {
        self.about = crate::about::load(cpu, self.loaded.as_ref().ok().map(|l| &l.env));
    }

    /// The draft if there is one, else the loaded config.
    pub fn config(&self) -> Option<&Config> {
        self.draft
            .as_ref()
            .or(self.loaded.as_ref().ok().map(|l| &l.cfg))
    }

    pub fn is_dirty(&self) -> bool {
        self.draft.is_some()
    }

    pub fn scale_factor(&self) -> f32 {
        self.scale_override
            .unwrap_or_else(|| self.prefs.scale_factor())
    }

    fn save_prefs(&mut self, what: &str) {
        if let Some(path) = &self.prefs_path
            && let Err(e) = prefs::save(path, &self.prefs)
        {
            self.notice = Some(format!("Cannot save the {what}: {e}"));
        }
    }

    /// Why `name` can't be deleted while the daemon has it pinned. Deleting
    /// it would make the daemon quietly switch to auto mode.
    pub fn pinned_message(&self, name: &str) -> Option<&'static str> {
        self.status
            .as_ref()
            .is_ok_and(|s| {
                s.mode == Mode::Manual
                    && (s.active_profile == name || self.repin.as_deref() == Some(name))
            })
            .then_some(PINNED_MESSAGE)
    }

    pub fn theme(&self) -> Theme {
        let dark = match self.prefs.theme {
            ThemePref::System => self.system_dark,
            ThemePref::Light => false,
            ThemePref::Dark => true,
        };
        if dark {
            return Theme::custom(
                "Ryzen Dark",
                Palette {
                    background: hex([0x1c, 0x1d, 0x20]),
                    text: hex([0xec, 0xec, 0xec]),
                    primary: hex([0xff, 0x64, 0x00]),
                    success: Color::from_rgb8(0x0a, 0xac, 0x23),
                    warning: Color::from_rgb8(0xfb, 0xb3, 0x15),
                    danger: Color::from_rgb8(0xe5, 0x48, 0x4d),
                },
            );
        }
        let light = Palette {
            background: hex([0xf6, 0xf6, 0xf6]),
            text: hex([0x3b, 0x3f, 0x46]),
            primary: hex([0xff, 0x94, 0x42]),
            success: hex([0x22, 0xc5, 0x5e]),
            warning: hex([0xf5, 0x9e, 0x0b]),
            danger: hex([0xf0, 0x52, 0x52]),
        };
        Theme::custom_with_fn("Ryzen Light", light, |p| {
            let mut ext = palette::Extended::generate(p);
            ext.primary.base = palette::Pair {
                color: p.primary,
                text: Color::WHITE,
            };
            ext.primary.strong = palette::Pair {
                color: hex([0xf0, 0x7d, 0x29]),
                text: Color::WHITE,
            };
            ext.primary.weak = palette::Pair::new(hex([0xff, 0xeb, 0xd9]), p.text);
            ext.danger.base = palette::Pair {
                color: p.danger,
                text: Color::WHITE,
            };
            ext.danger.strong = palette::Pair {
                color: hex([0xdc, 0x3c, 0x3c]),
                text: Color::WHITE,
            };
            ext.background.weakest = palette::Pair::new(Color::WHITE, p.text);
            ext.background.weak = palette::Pair::new(hex([0xf0, 0xf0, 0xf0]), p.text);
            ext.background.strong = palette::Pair::new(hex([0xdc, 0xdc, 0xdc]), p.text);
            ext
        })
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let mut subs = vec![
            time::every(Duration::from_secs(1)).map(|_| Message::SensorTick),
            time::every(Duration::from_secs(2)).map(|_| Message::StatusTick),
            system::theme_changes().map(Message::SystemTheme),
            window::close_requests().map(Message::CloseRequested),
        ];
        if self.renaming.is_some() || self.dialog.is_some() {
            subs.push(iced::event::listen_with(escape_pressed));
        }
        Subscription::batch(subs)
    }

    /// Applies one edit to the draft. The draft is dropped again when it
    /// matches the loaded config. Refused while a save runs: the reload after
    /// it would drop the edit.
    fn edit<T>(&mut self, f: impl FnOnce(&mut Config) -> Result<T, EditError>) -> Option<T> {
        if self.saving {
            self.notice = Some(SAVE_RUNNING.into());
            return None;
        }
        let loaded = self.loaded.as_ref().ok()?;
        let mut draft = self.draft.take().unwrap_or_else(|| loaded.cfg.clone());
        let result = f(&mut draft);
        self.draft = (draft != loaded.cfg).then_some(draft);
        match result {
            Ok(v) => {
                self.notice = None;
                Some(v)
            }
            Err(e) => {
                self.notice = Some(edit::error_message(&e));
                None
            }
        }
    }

    fn set_daemon(&mut self, f: impl FnOnce(&mut tdp_core::config::DaemonConfig)) {
        self.edit(|c| {
            f(&mut c.daemon);
            Ok(())
        });
    }

    fn reload(&mut self) {
        self.loaded = load(&self.config_path, self.class);
        self.draft = None;
        if self.stock_known {
            self.fill_stock();
        }
        self.renaming = None;
        if let Ok(l) = &self.loaded
            && !l.cfg.profiles.contains_key(&self.selected)
        {
            self.selected = first_profile(&l.cfg);
        }
    }

    fn rename_commit(&mut self) {
        let Some((old, text)) = self.renaming.clone() else {
            return;
        };
        let Some(new) = self.edit(|c| edit::rename(c, &old, &text)) else {
            return;
        };
        let pinned = self
            .status
            .as_ref()
            .is_ok_and(|s| s.mode == Mode::Manual && s.active_profile == old);
        if pinned || self.repin.as_deref() == Some(old.as_str()) {
            self.repin = Some(new.clone());
        }
        self.selected = new;
        self.renaming = None;
    }

    pub fn gpu_clock_fresh(&self, now: Instant) -> Option<f32> {
        let (at, ghz) = self.gpu_clock?;
        (now.saturating_duration_since(at) <= monitor::MAX_AGE).then_some(ghz)
    }

    /// Readings the daemon does not record for us, once a second.
    fn sample_locally(&mut self) {
        let now = Instant::now();
        if !self.daemon_history
            && let Some(t) = self.k10temp.as_deref().and_then(monitor::read_temp_c)
        {
            self.temp.push(now, t);
        }
        if !self.daemon_cpu_history {
            // Read every second, so the first usage delta is ready after one tick.
            let times = monitor::read_proc_stat_cpu_times(Path::new(monitor::PROC_STAT));
            let usage = self
                .prev_times
                .zip(times)
                .and_then(|(p, c)| monitor::usage_percent(p, c));
            self.prev_times = times;
            if let Some(c) = monitor::read_clock_ghz(Path::new(monitor::CPU_ROOT)) {
                self.clock.push(now, c);
            }
            if let Some(u) = usage {
                self.usage.push(now, u);
            }
        }
        if !self.daemon_gpu_history
            && let Some(dev) = self.amd_gpu.as_deref()
        {
            if let Some(u) = monitor::read_gpu_usage(dev) {
                self.gpu_usage.push(now, u);
            }
            if let Some(c) = monitor::read_gpu_clock_ghz(dev) {
                self.gpu_clock = Some((now, c));
            }
        }
        if !self.daemon_battery_history
            && let Some(w) =
                tdp_core::power::battery_draw_w(Path::new(tdp_core::power::SYSFS_POWER_SUPPLY))
        {
            self.battery_w.push(now, w);
        }
    }

    /// The daemon's history replaces the graphs, so they cover the time
    /// before the window opened.
    fn history(&mut self, r: Result<Readings, String>) {
        let now = Instant::now();
        let Ok(r) = r else {
            self.daemon_history = false;
            self.daemon_cpu_history = false;
            self.daemon_gpu_history = false;
            self.daemon_battery_history = false;
            return;
        };
        // Without any daemon temperature, keep reading k10temp here.
        self.daemon_history = !r.temp.is_empty();
        if self.daemon_history {
            self.temp = History::from_points(monitor::TEMP_SAMPLES, now, &r.temp);
        }
        self.power = History::from_points(monitor::POWER_SAMPLES, now, &r.power);
        // Older daemons send no clock or usage: keep sampling here.
        self.daemon_cpu_history = !r.clock.is_empty();
        if self.daemon_cpu_history {
            self.clock = History::from_points(monitor::CLOCK_SAMPLES, now, &r.clock);
            self.usage = History::from_points(monitor::USAGE_SAMPLES, now, &r.usage);
        }
        self.daemon_gpu_history = !r.gpu_usage.is_empty() || r.gpu_clock_ghz.is_some();
        if !r.gpu_usage.is_empty() {
            self.gpu_usage = History::from_points(monitor::GPU_SAMPLES, now, &r.gpu_usage);
        }
        if let Some(c) = r.gpu_clock_ghz {
            self.gpu_clock = Some((now, c));
        }
        self.daemon_battery_history = !r.battery_w.is_empty();
        if self.daemon_battery_history {
            self.battery_w = History::from_points(monitor::BATTERY_SAMPLES, now, &r.battery_w);
        }
    }

    /// A save or an action is running; anything that could open a second
    /// password prompt waits for it.
    pub fn locked(&self) -> bool {
        self.busy.is_some() || self.saving
    }

    fn save(&mut self) -> Task<Message> {
        if self.locked() {
            return Task::none();
        }
        let (Ok(loaded), Some(draft)) = (&self.loaded, &self.draft) else {
            return Task::none();
        };
        if let Err(e) = validate_for_cpu(draft, self.class) {
            self.notice = Some(e.to_string());
            return Task::none();
        }
        self.saving = true;
        self.notice = None;
        let (text, cfg) = (loaded.text.clone(), draft.clone());
        Task::perform(off_thread(move || save::save(&text, &cfg)), Message::Saved)
    }

    fn saved(&mut self, outcome: &SaveOutcome) -> Task<Message> {
        self.saving = false;
        self.notice = Some(save::message(outcome));
        let undo = self.reset_undo.take();
        if *outcome != SaveOutcome::Saved {
            if let Some((draft, selected, repin)) = undo {
                (self.draft, self.selected, self.repin) = (draft, selected, repin);
            }
            return Task::none();
        }
        let repin = after_save(outcome, self.repin.take());
        self.reload();
        repin.map_or_else(Task::none, |req| ask_daemon(req, Message::Status))
    }

    /// Messages from the Profiles tab.
    fn update_profile(&mut self, m: Message) {
        match m {
            Message::Select(name) => {
                self.selected = name;
                self.renaming = None;
                self.section = Section::Power;
            }
            Message::New => {
                let from = self.selected.clone();
                if let Some(name) = self.edit(|c| Ok(edit::new_profile(c, &from))) {
                    self.selected = name;
                }
            }
            Message::RenameText(t) => {
                if let Some((_, text)) = &mut self.renaming {
                    *text = t;
                }
            }
            Message::RenameCommit => self.rename_commit(),
            Message::Delete(name) => {
                if let Some(m) = self.pinned_message(&name) {
                    self.notice = Some(m.into());
                    return;
                }
                if self.edit(|c| edit::delete(c, &name)).is_some() && self.selected == name {
                    self.selected = self.config().map(first_profile).unwrap_or_default();
                }
            }
            Message::Reset => {
                let (sel, stock) = (self.selected.clone(), self.stock.clone());
                self.edit(|c| edit::reset(c, &sel, &stock));
            }
            Message::Section(s) => self.section = s,
            Message::SetChoice(setting, v) => self.edit_selected(|p| match setting {
                Setting::PowerMode => p.power_mode = Some(v),
                Setting::EnergyPref => p.energy_pref = Some(v),
                Setting::Governor => p.governor = Some(v),
                Setting::Boost | Setting::MaxClock => {}
            }),
            Message::SetBoost(on) => self.edit_selected(|p| p.boost = Some(on)),
            Message::SetMaxClock(mhz) => self.edit_selected(|p| p.max_clock_mhz = Some(mhz)),
            Message::SetUndervolt(n) => self.edit_selected(|p| p.undervolt = (n != 0).then_some(n)),
            Message::SetOpt(o, v) => self.edit_selected(|p| edit::set_opt(p, o, v)),
            Message::SetField(f, v) => {
                let (Ok(loaded), sel) = (&self.loaded, self.selected.clone()) else {
                    return;
                };
                let env = loaded.env;
                self.edit(|c| {
                    let p = c.profiles.get_mut(&sel).ok_or(EditError::Missing)?;
                    edit::set_field(p, f, v, &env);
                    Ok(())
                });
            }
            _ => {}
        }
    }

    /// Applies the typed value, clamped like its slider; text that isn't a
    /// number is dropped.
    fn commit_value(&mut self) {
        if let Some(e) = self.value_edit.take() {
            self.apply_typed(e.key, &e.text, false);
        }
    }

    fn type_value(&mut self, key: ValueKey, text: String) {
        self.apply_typed(key, &text, true);
        self.value_edit = Some(ValueEdit {
            key,
            text,
            at: Instant::now(),
        });
    }

    /// Once typing stops, an out-of-range value snaps into range.
    fn commit_after_pause(&mut self) {
        if self
            .value_edit
            .as_ref()
            .is_some_and(|e| e.at.elapsed() >= TYPING_PAUSE)
        {
            self.commit_value();
        }
    }

    /// Sets the setting from typed text. `live` (still typing) applies only
    /// values inside the slider's range, so "1" on the way to "18" waits.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "rounded and clamped to the slider's range first"
    )]
    fn apply_typed(&mut self, key: ValueKey, text: &str, live: bool) {
        let Ok(loaded) = &self.loaded else {
            return;
        };
        let env = loaded.env;
        let Ok(n) = text.trim().replace('\u{2212}', "-").parse::<f64>() else {
            return;
        };
        let span = |r: std::ops::RangeInclusive<u32>| (f64::from(*r.start()), f64::from(*r.end()));
        let (n, (lo, hi)) = match key {
            ValueKey::Field(f) => (n.round(), span(edit::field_range(f, &env))),
            ValueKey::Opt(o) => (n.round(), span(edit::opt_range(o, &env))),
            ValueKey::MaxClock => {
                let clock = self
                    .status
                    .as_ref()
                    .ok()
                    .and_then(|s| s.capabilities.cpu.clock_mhz);
                let Some((lo, hi)) = clock else {
                    return;
                };
                ((n * 1000.0).round(), span(lo..=hi))
            }
            ValueKey::Undervolt => (n.round(), (f64::from(env.undervolt_min), 0.0)),
        };
        if !n.is_finite() || (live && !(lo..=hi).contains(&n)) {
            return;
        }
        let v = n.clamp(lo, hi);
        match key {
            ValueKey::Field(f) => self.edit_selected(|p| edit::set_field(p, f, v as u32, &env)),
            ValueKey::Opt(o) => self.edit_selected(|p| edit::set_opt(p, o, Some(v as u32))),
            ValueKey::MaxClock => self.edit_selected(|p| p.max_clock_mhz = Some(v as u32)),
            ValueKey::Undervolt => {
                self.edit_selected(|p| p.undervolt = (v as i32 != 0).then_some(v as i32));
            }
        }
    }

    fn on_status(&mut self, r: Result<Status, String>) {
        if let Ok(s) = &r {
            if s.mode == Mode::Auto {
                self.repin = None;
            }
            if !self.stock_known {
                self.stock = edit::stock(s);
                self.stock_known = true;
                self.fill_stock();
            }
        }
        self.status = r;
    }

    fn edit_selected(&mut self, f: impl FnOnce(&mut Profile)) {
        let sel = self.selected.clone();
        self.edit(|c| {
            f(c.profiles.get_mut(&sel).ok_or(EditError::Missing)?);
            Ok(())
        });
    }

    /// Fills the stock CPU settings into the loaded config and the draft,
    /// so the editor shows real values without the config turning dirty.
    fn fill_stock(&mut self) {
        let Ok(loaded) = &mut self.loaded else {
            return;
        };
        edit::fill_stock(&mut loaded.cfg, &self.stock);
        if let Some(mut d) = self.draft.take() {
            edit::fill_stock(&mut d, &self.stock);
            self.draft = (d != loaded.cfg).then_some(d);
        }
    }

    /// Opens `d` unless a save or an action is running.
    fn open(&mut self, d: Dialog) {
        if !self.locked() {
            self.dialog = Some(d);
            self.dialog_notice = None;
            // The dialog covers the window; typing must not reach a rename field.
            self.renaming = None;
        }
    }

    /// Runs `cmd` as root off-thread; `ActionDone(a, ..)` reports back.
    fn run_admin(&mut self, a: Action, cmd: Cmd) -> Task<Message> {
        self.busy = Some(a);
        self.dialog_notice = None;
        Task::perform(off_thread(move || actions::run_admin(cmd)), move |o| {
            Message::ActionDone(a, o)
        })
    }

    /// Runs the Repair checks as the user, off-thread.
    fn check(&self) -> Task<Message> {
        let (path, class) = (self.config_path.clone(), self.class);
        Task::perform(
            off_thread(move || {
                let status = daemon(&Request::Status { info: true }).ok();
                health::evaluate(&actions::gather_facts(&path, class, status.as_ref()))
            }),
            Message::Checked,
        )
    }

    /// Saves the shipped defaults, keeping `[advanced]` and `[envelope]`:
    /// the save path refuses changes to them, and the GUI cannot edit them.
    fn reset(&mut self) -> Task<Message> {
        let Ok(loaded) = &self.loaded else {
            return Task::none();
        };
        let mut cfg = Config::builtin();
        cfg.advanced = loaded.cfg.advanced.clone();
        cfg.envelope = loaded.cfg.envelope.clone();
        if self.stock_known {
            // The loaded config was filled too; compare like with like.
            edit::fill_stock(&mut cfg, &self.stock);
        }
        let undo = (self.draft.clone(), self.selected.clone(), self.repin.take());
        if !cfg.profiles.contains_key(&self.selected) {
            self.selected = first_profile(&cfg);
        }
        self.renaming = None;
        self.dialog = None;
        // Already the defaults: dropping the edits is the whole reset.
        if cfg == loaded.cfg {
            self.draft = None;
            return Task::none();
        }
        self.draft = Some(cfg);
        let task = self.save();
        if self.saving {
            self.reset_undo = Some(undo);
        } else {
            (self.draft, self.selected, self.repin) = undo;
        }
        task
    }

    fn start(&mut self, a: Action) -> Task<Message> {
        if self.locked() {
            return Task::none();
        }
        match a {
            Action::Repair => {
                self.open(Dialog::Repair(None));
                self.check()
            }
            Action::Restart | Action::Redetect => self.run_admin(a, Cmd::Restart),
            Action::Uninstall => self.run_admin(a, Cmd::Uninstall),
            Action::Reset => self.reset(),
        }
    }

    fn action_done(&mut self, a: Action, o: &SaveOutcome) -> Task<Message> {
        let task = self.action_result(a, o);
        // Every action can change the service; show its state now.
        Task::batch([task, read_service_state()])
    }

    fn action_result(&mut self, a: Action, o: &SaveOutcome) -> Task<Message> {
        self.busy = None;
        let msg = actions::action_message(o);
        let saved = *o == SaveOutcome::Saved;
        match a {
            Action::Repair => {
                self.dialog_notice = Some(msg);
                if saved && !self.is_dirty() {
                    self.reload();
                    self.refresh_about(tdp_core::cpu::detect().ok().as_ref());
                }
                return self.check();
            }
            Action::Uninstall if saved => {
                if let Some(p) = &self.prefs_path {
                    let _ = std::fs::remove_file(p);
                }
                actions::stop_tray();
                return iced::exit();
            }
            Action::Uninstall => {
                self.dialog = Some(Dialog::Uninstall);
                self.dialog_notice = Some(msg);
            }
            Action::Restart | Action::Redetect => {
                self.notice = Some(msg);
                if a == Action::Redetect && saved {
                    let cpu = tdp_core::cpu::detect().ok();
                    self.redetected(cpu.as_ref());
                    self.refresh_about(cpu.as_ref());
                }
            }
            // Reset saves through Message::Saved instead of ActionDone.
            Action::Reset => {}
        }
        Task::none()
    }

    /// After a re-detect: the new CPU class and its envelope.
    fn redetected(&mut self, cpu: Option<&tdp_core::cpu::Cpu>) {
        self.class = cpu.map_or(CpuClass::Unknown, |c| c.class);
        if self.is_dirty() {
            // Keep unsaved edits and the text they started from, so a save
            // still catches an outside change; only the envelope refreshes.
            if let (Ok(old), Ok(new)) = (&mut self.loaded, load(&self.config_path, self.class)) {
                old.env = new.env;
            }
        } else {
            self.reload();
        }
    }

    /// Messages from the Service and Hardware cards and their dialogs.
    fn update_action(&mut self, m: Message) -> Task<Message> {
        match m {
            Message::Action(a) => return self.start(a),
            Message::ActionDone(a, o) => return self.action_done(a, &o),
            Message::ShowLogs if !self.locked() => {
                self.open(Dialog::Logs(Log::Loading));
                return Task::perform(off_thread(actions::read_logs), Message::Logs);
            }
            Message::Logs(t) => {
                if let Some(Dialog::Logs(l)) = &mut self.dialog {
                    *l = t.map_or(Log::Unavailable, Log::Text);
                }
            }
            Message::CopyLogs => {
                if let Some(Dialog::Logs(Log::Text(t))) = &self.dialog {
                    return iced::clipboard::write(t.clone());
                }
            }
            Message::ConfirmUninstall => {
                self.open(Dialog::Uninstall);
                // The window closes once uninstall succeeds, so say it now.
                let note = || tdp_core::access::iomem_note_at(Path::new("/"));
                return Task::perform(off_thread(note), Message::UninstallNote);
            }
            Message::UninstallNote(note) => {
                if self.dialog == Some(Dialog::Uninstall) && self.busy.is_none() {
                    self.dialog_notice = note;
                }
            }
            Message::ConfirmReset => self.open(Dialog::Reset),
            Message::Checked(c) => {
                if let Some(Dialog::Repair(r)) = &mut self.dialog {
                    *r = Some(c);
                }
            }
            Message::Fix if !self.locked() => {
                if let Some(Dialog::Repair(checks)) = &self.dialog {
                    let checks = checks.clone().unwrap_or_default();
                    if health::problems(&checks).contains(&Check::PowerAccess) {
                        self.dialog = Some(Dialog::AllowPowerLimits(checks));
                        return Task::none();
                    }
                    return self.run_admin(Action::Repair, Cmd::Repair);
                }
            }
            Message::AllowPowerLimits if !self.locked() => {
                if let Some(Dialog::AllowPowerLimits(checks)) = self.dialog.take() {
                    self.dialog = Some(Dialog::Repair(Some(checks)));
                    return self.run_admin(Action::Repair, Cmd::RepairAllowBootFix);
                }
            }
            Message::SkipPowerLimits if !self.locked() => {
                if let Some(Dialog::AllowPowerLimits(checks)) = self.dialog.take() {
                    self.dialog = Some(Dialog::Repair(Some(checks)));
                    return self.run_admin(Action::Repair, Cmd::Repair);
                }
            }
            Message::CloseDialog => {
                if self.busy.is_none() {
                    self.dialog = None;
                    self.dialog_notice = None;
                }
            }
            Message::ServiceState(s) => self.service_state = s.into(),
            _ => {}
        }
        Task::none()
    }

    /// Closes at once unless there are unsaved edits or Uninstall is running.
    fn close_requested(&mut self, id: window::Id) -> Task<Message> {
        // Closing now would leave the password dialog and the tray behind.
        if self.busy == Some(Action::Uninstall) {
            self.notice = Some(UNINSTALL_RUNNING.into());
            return Task::none();
        }
        if !self.is_dirty() {
            return window::close(id);
        }
        self.close_id = Some(id);
        self.confirm_close = true;
        Task::none()
    }

    fn switch_tab(&mut self, t: Tab) -> Task<Message> {
        let changed = self.tab != t;
        if changed && self.busy != Some(Action::Uninstall) {
            self.notice = None;
        }
        self.tab = t;
        if t == Tab::Settings {
            return Task::batch([
                read_service_state(),
                Task::perform(off_thread(actions::read_autostart), Message::AutostartState),
            ]);
        }
        if changed && t == Tab::Status {
            return Task::perform(off_thread(daemon_history), Message::History);
        }
        Task::none()
    }

    fn status_tick(&self) -> Task<Message> {
        let mut tasks = vec![ask_daemon(Request::Status { info: false }, Message::Status)];
        if self.tab == Tab::Status {
            tasks.push(Task::perform(off_thread(daemon_history), Message::History));
        }
        if self.tab == Tab::Settings {
            tasks.push(read_service_state());
        }
        Task::batch(tasks)
    }

    /// A typed value applies on Enter or when the user moves on; moving its
    /// slider instead drops it.
    fn settle_value_edit(&mut self, m: &Message) {
        match m {
            Message::SetField(..)
            | Message::SetOpt(..)
            | Message::SetMaxClock(_)
            | Message::SetUndervolt(_)
            | Message::Delete(_)
            | Message::Reload
            | Message::Discard => self.value_edit = None,
            Message::Save
            | Message::Select(_)
            | Message::Section(_)
            | Message::Tab(_)
            | Message::New
            | Message::Reset
            | Message::ValueCommit => self.commit_value(),
            Message::ValueText(k, _) if self.value_edit.as_ref().is_some_and(|e| e.key != *k) => {
                self.commit_value();
            }
            _ => {}
        }
    }

    /// Messages from the Power source and Mode at startup settings.
    fn update_daemon(&mut self, m: Message) {
        match m {
            Message::SetAc(p) => self.set_daemon(|d| d.ac_profile = p),
            Message::SetBattery(p) => self.set_daemon(|d| d.battery_profile = p),
            Message::SetLowBattery(p) => {
                self.edit(|c| {
                    edit::set_low_battery(c, p);
                    Ok(())
                });
            }
            Message::SetLowPercent(n) => self.set_daemon(|d| d.low_battery_percent = Some(n)),
            Message::SetReapply(s) => self.set_daemon(|d| d.reapply_interval_secs = s),
            Message::SetDefaultMode(mode) => self.set_daemon(|d| d.default_mode = mode),
            _ => {}
        }
    }

    #[expect(clippy::too_many_lines, reason = "one flat message router reads best")]
    pub fn update(&mut self, m: Message) -> Task<Message> {
        self.settle_value_edit(&m);
        match m {
            Message::ValueText(key, text) => self.type_value(key, text),
            Message::SetAutostart(on) => return set_autostart(on),
            Message::AutostartState(on) | Message::AutostartSet(Ok(on)) => self.autostart = on,
            Message::AutostartSet(Err(e)) => {
                self.notice = Some(format!("Cannot change Start at login: {e}"));
            }
            Message::StartRename(name) => {
                self.renaming = Some((name.clone(), name));
                return iced::widget::operation::focus(RENAME_ID);
            }
            Message::Tab(t) => return self.switch_tab(t),
            Message::SensorTick => {
                self.commit_after_pause();
                self.sample_locally();
            }
            Message::StatusTick => return self.status_tick(),
            Message::Status(r) => self.on_status(r),
            Message::History(r) => self.history(r),
            Message::ModeAuto | Message::PickManual(_) => {
                if self.status.is_ok()
                    && let Some(req) = mode_request(&m)
                {
                    return ask_daemon(req, Message::Status);
                }
            }
            m @ (Message::Select(_)
            | Message::New
            | Message::RenameText(_)
            | Message::RenameCommit
            | Message::Delete(_)
            | Message::Reset
            | Message::SetField(..)
            | Message::Section(_)
            | Message::SetChoice(..)
            | Message::SetBoost(_)
            | Message::SetMaxClock(_)
            | Message::SetUndervolt(_)
            | Message::SetOpt(..)) => self.update_profile(m),
            m @ (Message::SetAc(_)
            | Message::SetBattery(_)
            | Message::SetLowBattery(_)
            | Message::SetLowPercent(_)
            | Message::SetReapply(_)
            | Message::SetDefaultMode(_)) => self.update_daemon(m),
            Message::SetTheme(t) => {
                self.prefs.theme = t;
                self.save_prefs("theme");
            }
            Message::SetScale(s) => {
                self.prefs.scale = s.clamp(prefs::SCALE_MIN, prefs::SCALE_MAX);
                self.scale_override = None;
                self.save_prefs("scale");
                return window::oldest().and_then(|id| {
                    window::resize(id, iced::Size::new(WINDOW_WIDTH, WINDOW_HEIGHT))
                });
            }
            Message::SystemTheme(mode) => self.system_dark = mode == iced::theme::Mode::Dark,
            Message::Discard if !self.locked() => {
                self.draft = None;
                self.renaming = None;
                self.repin = None;
                self.notice = None;
            }
            Message::ValueCommit | Message::Discard => {}
            Message::Save => return self.save(),
            Message::Saved(outcome) => return self.saved(&outcome),
            Message::Reload => {
                self.reload();
                self.repin = None;
                self.notice = None;
            }
            Message::CloseRequested(id) => return self.close_requested(id),
            Message::Escape if self.dialog.is_some() => {
                return self.update_action(Message::CloseDialog);
            }
            Message::Escape => self.renaming = None,
            Message::OpenSource => open_source(),
            m @ (Message::Action(_)
            | Message::ActionDone(..)
            | Message::ShowLogs
            | Message::Logs(_)
            | Message::CopyLogs
            | Message::ConfirmUninstall
            | Message::UninstallNote(_)
            | Message::ConfirmReset
            | Message::Checked(_)
            | Message::Fix
            | Message::AllowPowerLimits
            | Message::SkipPowerLimits
            | Message::CloseDialog
            | Message::ServiceState(_)) => return self.update_action(m),
            Message::ConfirmClose(close) => {
                self.confirm_close = false;
                if close && let Some(id) = self.close_id.take() {
                    return window::close(id);
                }
            }
        }
        Task::none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tdp_core::config::{DEFAULT_CONFIG_TOML, render};

    fn loaded(text: &str) -> Loaded {
        let cfg = Config::parse(text).unwrap();
        let env = validate_for_cpu(&cfg, CpuClass::U).unwrap();
        Loaded {
            text: text.into(),
            cfg,
            env,
        }
    }

    fn app_with(text: &str, name: &str) -> App {
        let dir = std::env::temp_dir().join(format!("tdp-gui-app-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        App::for_test(loaded(text), dir.join("gui.toml"))
    }

    fn app() -> App {
        app_with(DEFAULT_CONFIG_TOML, "default")
    }

    fn send(a: &mut App, m: Message) {
        let _ = a.update(m);
    }

    fn sample_status(mode: Mode, active: &str) -> Status {
        Status {
            mode,
            active_profile: active.into(),
            on_ac: Some(true),
            cpu_model: "AMD Ryzen 5 3500U".into(),
            cpu_class: CpuClass::U,
            dry_run: false,
            last_apply: None,
            apply_pending: false,
            info: None,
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

    fn status_with_caps() -> Status {
        let mut s = sample_status(Mode::Auto, "balanced");
        s.capabilities.cpu.governors = vec!["ondemand".into(), "performance".into()];
        s.capabilities.cpu.boost = true;
        s.capabilities.cpu.clock_mhz = Some((1400, 3700));
        s.stock_governor = Some("ondemand".into());
        s
    }

    #[test]
    fn fill_on_first_status_is_not_dirty() {
        let mut a = app();
        send(&mut a, Message::Status(Ok(status_with_caps())));
        assert!(!a.is_dirty());
        let p = &a.config().unwrap().profiles["balanced"];
        assert_eq!(p.governor.as_deref(), Some("ondemand"));
        assert_eq!(
            (p.boost, p.undervolt, p.max_clock_mhz),
            (Some(true), None, Some(3700))
        );
        // An edit made before the first status keeps the draft dirty and filled.
        let mut a = app();
        send(&mut a, Message::Select("balanced".into()));
        send(&mut a, Message::SetField(Field::PowerLimit, 18));
        send(&mut a, Message::Status(Ok(status_with_caps())));
        assert!(a.is_dirty());
        assert_eq!(
            a.draft.as_ref().unwrap().profiles["balanced"]
                .governor
                .as_deref(),
            Some("ondemand")
        );
        send(
            &mut a,
            Message::SetChoice(Setting::Governor, "performance".into()),
        );
        send(&mut a, Message::SetBoost(false));
        send(&mut a, Message::SetMaxClock(2400));
        send(&mut a, Message::SetUndervolt(-5));
        send(&mut a, Message::SetOpt(Opt::SkinTemp, Some(45)));
        let p = &a.draft.as_ref().unwrap().profiles["balanced"];
        assert_eq!(p.governor.as_deref(), Some("performance"));
        assert_eq!(
            (p.boost, p.max_clock_mhz, p.undervolt, p.skin_temp_c),
            (Some(false), Some(2400), Some(-5), Some(45))
        );
    }

    #[test]
    fn select_resets_section() {
        let mut a = app();
        send(&mut a, Message::Section(Section::Cpu));
        assert_eq!(a.section, Section::Cpu);
        send(&mut a, Message::Section(Section::Graphics));
        assert_eq!(a.section, Section::Graphics);
        send(&mut a, Message::Select("turbo".into()));
        assert_eq!(a.section, Section::Power);
    }

    #[test]
    fn edits_track_dirty_and_discard() {
        let mut a = app();
        send(&mut a, Message::Select("balanced".into()));
        send(&mut a, Message::SetField(Field::PowerLimit, 18));
        assert!(a.is_dirty());
        send(&mut a, Message::SetField(Field::PowerLimit, 15));
        send(&mut a, Message::SetField(Field::AveragePower, 15));
        send(&mut a, Message::SetField(Field::BoostPower, 20));
        assert!(!a.is_dirty(), "back to the loaded values");
        send(&mut a, Message::SetReapply(120));
        assert!(a.is_dirty());
        send(&mut a, Message::Discard);
        assert!(!a.is_dirty());
    }

    #[test]
    fn theme_saves_at_once_and_is_not_a_config_edit() {
        let mut a = app_with(DEFAULT_CONFIG_TOML, "theme");
        send(&mut a, Message::SetTheme(ThemePref::Dark));
        assert!(!a.is_dirty());
        let path = a.prefs_path.clone().unwrap();
        assert_eq!(prefs::load(&path).theme, ThemePref::Dark);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn scale_saves_at_once_and_is_not_a_config_edit() {
        let mut a = app_with(DEFAULT_CONFIG_TOML, "scale");
        a.scale_override = Some(1.5);
        send(&mut a, Message::SetScale(125));
        assert!(!a.is_dirty());
        assert_eq!(a.scale_factor(), 1.25);
        let path = a.prefs_path.clone().unwrap();
        assert_eq!(prefs::load(&path).scale, 125);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn mode_requests() {
        assert_eq!(mode_request(&Message::ModeAuto), Some(Request::Auto));
        assert_eq!(
            mode_request(&Message::PickManual("turbo".into())),
            Some(Request::Set {
                profile: "turbo".into()
            })
        );
        assert_eq!(mode_request(&Message::Discard), None);
    }

    #[test]
    fn rename_of_pinned_profile_repins_after_save() {
        let mut a = app();
        send(&mut a, Message::New);
        assert_eq!(a.selected, "custom-1");
        send(
            &mut a,
            Message::Status(Ok(sample_status(Mode::Manual, "custom-1"))),
        );
        send(&mut a, Message::StartRename("custom-1".into()));
        send(&mut a, Message::RenameText("Gaming".into()));
        send(&mut a, Message::RenameCommit);
        assert_eq!(a.selected, "gaming");
        assert_eq!(a.renaming, None);
        assert_eq!(
            after_save(&SaveOutcome::Saved, a.repin.clone()),
            Some(Request::Set {
                profile: "gaming".into()
            })
        );
        assert_eq!(
            after_save(&SaveOutcome::Cancelled, Some("gaming".into())),
            None
        );
    }

    #[test]
    fn pinned_profile_cannot_be_deleted() {
        let mut a = app();
        send(&mut a, Message::New);
        send(
            &mut a,
            Message::Status(Ok(sample_status(Mode::Manual, "custom-1"))),
        );
        assert_eq!(a.pinned_message("custom-1"), Some(PINNED_MESSAGE));
        send(&mut a, Message::Delete("custom-1".into()));
        assert!(a.config().unwrap().profiles.contains_key("custom-1"));
        assert_eq!(a.notice.as_deref(), Some(PINNED_MESSAGE));
        send(
            &mut a,
            Message::Status(Ok(sample_status(Mode::Auto, "custom-1"))),
        );
        send(&mut a, Message::Delete("custom-1".into()));
        assert!(!a.config().unwrap().profiles.contains_key("custom-1"));
    }

    #[test]
    fn escape_closes_dialog_or_cancels_rename_even_when_the_field_has_it() {
        use iced::keyboard::{Event as Key, Location, Modifiers, key};
        let press = |k: keyboard::Key| {
            iced::Event::Keyboard(Key::KeyPressed {
                key: k.clone(),
                modified_key: k,
                physical_key: key::Physical::Unidentified(key::NativeCode::Unidentified),
                location: Location::Standard,
                modifiers: Modifiers::empty(),
                text: None,
                repeat: false,
            })
        };
        let esc = press(keyboard::Key::Named(key::Named::Escape));
        let id = window::Id::unique();
        for status in [iced::event::Status::Captured, iced::event::Status::Ignored] {
            assert!(matches!(
                escape_pressed(esc.clone(), status, id),
                Some(Message::Escape)
            ));
        }
        let a = press(keyboard::Key::Character("a".into()));
        assert!(escape_pressed(a, iced::event::Status::Ignored, id).is_none());
    }

    #[test]
    fn bad_rename_sets_notice_and_keeps_field_open() {
        let mut a = app();
        send(&mut a, Message::New);
        send(&mut a, Message::StartRename("custom-1".into()));
        send(&mut a, Message::RenameText("my profile".into()));
        send(&mut a, Message::RenameCommit);
        assert!(a.notice.is_some());
        assert!(a.renaming.is_some());
        assert!(a.config().unwrap().profiles.contains_key("custom-1"));
    }

    #[test]
    fn status_error_keeps_temperature_and_clears_power() {
        let mut a = app();
        a.temp.push(Instant::now(), 50.0);
        send(&mut a, Message::Status(Err("daemon not running".into())));
        assert_eq!(a.temp.latest(), Some(50.0));
        assert!(a.status.is_err());
        send(&mut a, Message::History(Err("daemon not running".into())));
        assert_eq!(a.power.latest(), None);
    }

    #[test]
    fn history_seeds_all_six_series() {
        let mut a = app();
        let now = Instant::now();
        send(
            &mut a,
            Message::History(Ok(Readings {
                temp: vec![(0.0, 50.0)],
                power: vec![(0.0, 5.0)],
                clock: vec![(0.0, 2.1)],
                usage: vec![(0.0, 34.0)],
                gpu_usage: vec![(0.0, 74.0)],
                gpu_clock_ghz: Some(1.5),
                battery_w: vec![(0.0, 18.4)],
            })),
        );
        assert_eq!(a.clock.latest(), Some(2.1));
        assert_eq!(a.usage.latest(), Some(34.0));
        assert_eq!(a.gpu_usage.latest(), Some(74.0));
        assert_eq!(a.gpu_clock_fresh(now), Some(1.5));
        assert_eq!(a.battery_w.latest(), Some(18.4));
        assert_eq!(
            a.gpu_clock_fresh(now + monitor::MAX_AGE + Duration::from_secs(1)),
            None
        );
    }

    #[test]
    fn older_daemon_keeps_local_clock_gpu_and_battery() {
        let mut a = app();
        let now = Instant::now();
        a.clock.push(now, 1.8);
        a.usage.push(now, 12.0);
        a.gpu_usage.push(now, 40.0);
        a.gpu_clock = Some((now, 1.1));
        a.battery_w.push(now, 14.2);
        send(
            &mut a,
            Message::History(Ok(Readings {
                temp: vec![(0.0, 50.0)],
                ..Readings::default()
            })),
        );
        assert_eq!(
            (
                a.clock.latest(),
                a.usage.latest(),
                a.gpu_usage.latest(),
                a.gpu_clock_fresh(now),
                a.battery_w.latest()
            ),
            (Some(1.8), Some(12.0), Some(40.0), Some(1.1), Some(14.2))
        );
        assert!(!a.daemon_gpu_history);
        assert!(!a.daemon_battery_history);
    }

    #[test]
    fn graphs_come_from_the_daemon() {
        let mut a = app();
        let temp = vec![(240.0, 48.0), (2.0, 51.0)];
        let power = vec![(5.0, 4.5)];
        send(
            &mut a,
            Message::History(Ok(Readings {
                temp,
                power,
                ..Readings::default()
            })),
        );
        assert_eq!((a.temp.latest(), a.power.latest()), (Some(51.0), Some(4.5)));
        assert_eq!(
            a.temp.points(Instant::now()).len(),
            2,
            "kept from before the window opened"
        );
        assert!(a.daemon_history);
        send(&mut a, Message::History(Err("daemon not running".into())));
        assert!(!a.daemon_history, "local temperature readings take over");
    }

    #[test]
    fn unlisted_values_survive_render() {
        let text = DEFAULT_CONFIG_TOML
            .replace("reapply_interval_secs = 60", "reapply_interval_secs = 45")
            .replace("low_battery_percent = 20", "low_battery_percent = 17");
        let mut a = app_with(&text, "unlisted");
        send(&mut a, Message::Select("balanced".into()));
        send(&mut a, Message::SetField(Field::TempLimit, 85));
        let back = Config::parse(&render(a.config().unwrap())).unwrap();
        assert_eq!(
            (
                back.daemon.reapply_interval_secs,
                back.daemon.low_battery_percent
            ),
            (45, Some(17))
        );
    }

    #[test]
    fn invalid_draft_is_not_sent_to_pkexec() {
        let mut a = app();
        send(&mut a, Message::Select("balanced".into()));
        send(&mut a, Message::SetField(Field::PowerLimit, 18));
        a.draft.as_mut().unwrap().daemon.ac_profile = "missing".into();
        send(&mut a, Message::Save);
        assert!(!a.saving);
        assert!(a.notice.is_some());
    }

    #[test]
    fn close_asks_only_when_dirty() {
        let mut a = app();
        let id = iced::window::Id::unique();
        send(&mut a, Message::CloseRequested(id));
        assert!(!a.confirm_close);
        send(&mut a, Message::SetReapply(120));
        send(&mut a, Message::CloseRequested(id));
        assert!(a.confirm_close);
        send(&mut a, Message::ConfirmClose(false));
        assert!(!a.confirm_close);
    }

    #[test]
    fn second_action_ignored_while_busy() {
        let mut a = app();
        send(&mut a, Message::Action(Action::Restart));
        assert_eq!(a.busy, Some(Action::Restart));
        send(&mut a, Message::Action(Action::Repair));
        send(&mut a, Message::Action(Action::Uninstall));
        assert_eq!(a.busy, Some(Action::Restart));
        assert!(a.dialog.is_none());
    }

    #[test]
    fn close_waits_for_uninstall() {
        let mut a = app();
        a.busy = Some(Action::Uninstall);
        send(&mut a, Message::CloseRequested(window::Id::unique()));
        assert_eq!(a.notice.as_deref(), Some(UNINSTALL_RUNNING));
        assert!(!a.confirm_close);
    }

    #[test]
    fn uninstall_failure_keeps_window() {
        let mut a = app_with(DEFAULT_CONFIG_TOML, "uninstall");
        send(&mut a, Message::SetTheme(ThemePref::Dark));
        let path = a.prefs_path.clone().unwrap();
        assert!(path.exists());
        send(
            &mut a,
            Message::ActionDone(
                Action::Uninstall,
                SaveOutcome::Failed("pacman failed".into()),
            ),
        );
        assert_eq!(a.dialog, Some(Dialog::Uninstall));
        assert_eq!(a.dialog_notice, Some("pacman failed".into()));
        assert!(path.exists());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    /// An app whose config file is `on_disk`, in a temp dir, loaded as
    /// `DEFAULT_CONFIG_TOML`.
    fn app_on_disk(on_disk: &str, name: &str) -> App {
        let mut a = app_with(DEFAULT_CONFIG_TOML, name);
        let dir = a.prefs_path.as_ref().unwrap().parent().unwrap().to_owned();
        std::fs::create_dir_all(&dir).unwrap();
        a.config_path = dir.join("config.toml");
        std::fs::write(&a.config_path, on_disk).unwrap();
        a
    }

    fn cpu_u() -> tdp_core::cpu::Cpu {
        tdp_core::cpu::Cpu {
            model: "AMD Ryzen 5 PRO 3500U".into(),
            class: CpuClass::U,
        }
    }

    #[test]
    fn redetect_keeps_draft_and_the_text_it_was_made_from() {
        let changed =
            DEFAULT_CONFIG_TOML.replace("reapply_interval_secs = 60", "reapply_interval_secs = 90");
        assert_ne!(changed, DEFAULT_CONFIG_TOML);
        let mut a = app_on_disk(&changed, "redetect-dirty");
        send(&mut a, Message::SetReapply(120));
        a.redetected(Some(&cpu_u()));
        assert_eq!(a.draft.as_ref().unwrap().daemon.reapply_interval_secs, 120);
        // The save still checks against the text the edits started from.
        assert_eq!(a.loaded.as_ref().unwrap().text, DEFAULT_CONFIG_TOML);
    }

    #[test]
    fn redetect_without_edits_reloads_the_file() {
        let changed =
            DEFAULT_CONFIG_TOML.replace("reapply_interval_secs = 60", "reapply_interval_secs = 90");
        let mut a = app_on_disk(&changed, "redetect-clean");
        a.redetected(Some(&cpu_u()));
        assert_eq!(a.loaded.as_ref().unwrap().text, changed);
        assert!(!a.is_dirty());
    }

    #[test]
    fn discard_ignored_while_saving() {
        let mut a = app();
        send(&mut a, Message::SetReapply(120));
        a.saving = true;
        send(&mut a, Message::Discard);
        assert!(a.is_dirty());
    }

    #[test]
    fn edits_refused_while_saving() {
        let mut a = app();
        send(&mut a, Message::SetReapply(120));
        a.saving = true;
        send(&mut a, Message::SetReapply(300));
        assert_eq!(a.config().unwrap().daemon.reapply_interval_secs, 120);
        assert_eq!(a.notice.as_deref(), Some(SAVE_RUNNING));
        send(&mut a, Message::Saved(SaveOutcome::Cancelled));
        send(&mut a, Message::SetReapply(300));
        assert_eq!(a.config().unwrap().daemon.reapply_interval_secs, 300);
    }

    #[test]
    fn dialog_ends_rename() {
        let mut a = app();
        a.renaming = Some(("silent".into(), "sil".into()));
        send(&mut a, Message::ConfirmReset);
        assert!(a.dialog.is_some());
        assert!(a.renaming.is_none());
    }

    #[test]
    fn service_state_read_on_settings_and_after_actions() {
        let mut a = app();
        assert_eq!(a.update(Message::Tab(Tab::Status)).units(), 0);
        // The service state and Start at login.
        assert_eq!(a.update(Message::Tab(Tab::Settings)).units(), 2);
        let t = a.update(Message::ActionDone(Action::Restart, SaveOutcome::Saved));
        assert_eq!(t.units(), 1);
    }

    #[test]
    fn logs_loading_is_not_unavailable() {
        let mut a = app();
        send(&mut a, Message::ShowLogs);
        assert_eq!(a.dialog, Some(Dialog::Logs(Log::Loading)));
        send(&mut a, Message::Logs(None));
        assert_eq!(a.dialog, Some(Dialog::Logs(Log::Unavailable)));
    }

    #[test]
    fn action_ignored_while_saving() {
        let mut a = app();
        a.saving = true;
        send(&mut a, Message::Action(Action::Restart));
        assert!(a.busy.is_none());
        send(&mut a, Message::Action(Action::Repair));
        assert!(a.dialog.is_none());
    }

    #[test]
    fn save_ignored_while_busy() {
        let mut a = app();
        send(&mut a, Message::SetReapply(120));
        a.busy = Some(Action::Restart);
        send(&mut a, Message::Save);
        assert!(!a.saving);
    }

    #[test]
    fn reset_cancel_restores_edits() {
        let text =
            DEFAULT_CONFIG_TOML.replace("reapply_interval_secs = 60", "reapply_interval_secs = 45");
        let mut a = app_with(&text, "reset-cancel");
        send(&mut a, Message::New);
        send(&mut a, Message::SetReapply(120));
        send(&mut a, Message::Action(Action::Reset));
        assert!(a.saving, "the reset's save started (its task is dropped)");
        assert_eq!(a.selected, "balanced");
        send(&mut a, Message::Saved(SaveOutcome::Cancelled));
        let draft = a.draft.as_ref().unwrap();
        assert_eq!(draft.daemon.reapply_interval_secs, 120);
        assert!(draft.profiles.contains_key("custom-1"));
        assert_eq!(a.selected, "custom-1");
    }

    #[test]
    fn reset_on_default_config_clears_edits() {
        let mut a = app();
        send(&mut a, Message::SetReapply(120));
        assert!(a.is_dirty());
        send(&mut a, Message::Action(Action::Reset));
        assert!(!a.is_dirty());
        assert!(a.dialog.is_none());
        assert!(!a.saving);
    }

    #[test]
    fn reset_keeps_advanced_and_envelope() {
        let text = DEFAULT_CONFIG_TOML
            .replace("force = false", "force = true")
            .replace("# [envelope]", "[envelope]\nstapm_max_w = 30")
            .replace("reapply_interval_secs = 60", "reapply_interval_secs = 45");
        let mut a = app_with(&text, "reset");
        send(&mut a, Message::Action(Action::Reset));
        let draft = a.draft.as_ref().unwrap();
        let defaults = Config::parse(DEFAULT_CONFIG_TOML).unwrap();
        assert!(draft.advanced.force);
        assert_eq!(draft.envelope.stapm_max_w, Some(30));
        assert_eq!(draft.profiles, defaults.profiles);
        assert_eq!(draft.daemon, defaults.daemon);
    }

    #[test]
    fn broken_config_can_repair_and_reloads_on_success() {
        let dir = std::env::temp_dir().join(format!("tdp-gui-app-{}-repair", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cfg_path = dir.join("config.toml");
        std::fs::write(&cfg_path, DEFAULT_CONFIG_TOML).unwrap();

        let mut a = App::new(
            Err("cannot parse config".into()),
            Some(dir.join("gui.toml")),
            None,
            None,
            CpuClass::U,
        );
        a.config_path = cfg_path;
        send(&mut a, Message::Action(Action::Repair));
        assert_eq!(a.dialog, Some(Dialog::Repair(None)));
        send(
            &mut a,
            Message::ActionDone(Action::Repair, SaveOutcome::Saved),
        );
        assert!(a.loaded.is_ok());
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn typed(a: &mut App, key: ValueKey, text: &str) {
        send(a, Message::ValueText(key, text.into()));
        send(a, Message::ValueCommit);
    }

    fn balanced(a: &App) -> &tdp_core::config::Profile {
        &a.config().unwrap().profiles["balanced"]
    }

    #[test]
    fn typed_value_applies_while_typing() {
        let mut a = app();
        send(&mut a, Message::Select("balanced".into()));
        let key = ValueKey::Field(Field::PowerLimit);
        send(&mut a, Message::ValueText(key, "1".into()));
        assert_eq!(balanced(&a).stapm_w, 15, "1 W is out of range: wait");
        send(&mut a, Message::ValueText(key, "18".into()));
        assert_eq!(balanced(&a).stapm_w, 18, "no Enter needed");
        assert!(a.value_edit.is_some(), "the box keeps what was typed");
        typed(&mut a, ValueKey::Opt(Opt::GfxMax), "800");
        assert_eq!(balanced(&a).gfx_max_mhz, Some(800));
    }

    #[test]
    fn out_of_range_value_snaps_after_a_pause_or_enter() {
        let mut a = app();
        send(&mut a, Message::Select("balanced".into()));
        let key = ValueKey::Field(Field::PowerLimit);
        send(&mut a, Message::ValueText(key, "99".into()));
        send(&mut a, Message::SensorTick);
        assert_eq!(balanced(&a).stapm_w, 15, "still typing");
        a.value_edit.as_mut().unwrap().at -= TYPING_PAUSE;
        send(&mut a, Message::SensorTick);
        assert_eq!(balanced(&a).stapm_w, 25);
        assert_eq!(a.value_edit, None);
        typed(&mut a, key, "abc");
        assert_eq!(balanced(&a).stapm_w, 25);
        assert_eq!(a.value_edit, None);
    }

    #[test]
    fn typed_clock_and_undervolt() {
        let mut a = app();
        send(&mut a, Message::Status(Ok(status_with_caps())));
        send(&mut a, Message::Select("balanced".into()));
        typed(&mut a, ValueKey::MaxClock, "1.6");
        assert_eq!(balanced(&a).max_clock_mhz, Some(1600));
        typed(&mut a, ValueKey::MaxClock, "9");
        assert_eq!(balanced(&a).max_clock_mhz, Some(3700));
        typed(&mut a, ValueKey::Undervolt, "\u{2212}12");
        assert_eq!(balanced(&a).undervolt, Some(-12));
        typed(&mut a, ValueKey::Undervolt, "-40");
        assert_eq!(balanced(&a).undervolt, Some(-30));
    }

    #[test]
    fn pending_edit_commits_on_navigation_and_slider_wins() {
        let mut a = app();
        send(&mut a, Message::Select("balanced".into()));
        send(
            &mut a,
            Message::ValueText(ValueKey::Field(Field::TempLimit), "80".into()),
        );
        send(&mut a, Message::Section(Section::Cpu));
        assert_eq!(balanced(&a).temp_c, 80);
        send(
            &mut a,
            Message::ValueText(ValueKey::Field(Field::TempLimit), "70".into()),
        );
        send(&mut a, Message::SetField(Field::TempLimit, 85));
        assert_eq!(balanced(&a).temp_c, 85);
        assert_eq!(a.value_edit, None);
    }

    #[test]
    fn autostart_state_shown() {
        let mut a = app();
        assert_eq!(a.autostart, None);
        send(&mut a, Message::AutostartState(Some(false)));
        assert_eq!(a.autostart, Some(false));
    }

    #[test]
    fn fix_needs_confirm_for_power_access() {
        let mut a = app();
        let checks = vec![
            (Check::ServiceRunning, State::Ok),
            (Check::PowerAccess, State::Problem),
        ];
        a.dialog = Some(Dialog::Repair(Some(checks.clone())));
        send(&mut a, Message::Fix);
        assert_eq!(a.dialog, Some(Dialog::AllowPowerLimits(checks.clone())));
        assert_eq!(a.busy, None);
        send(&mut a, Message::AllowPowerLimits);
        assert_eq!(a.busy, Some(Action::Repair));
        assert_eq!(a.dialog, Some(Dialog::Repair(Some(checks))));
        // Without a power access problem Fix runs straight away.
        let mut a = app();
        a.dialog = Some(Dialog::Repair(Some(vec![(
            Check::ServiceRunning,
            State::Problem,
        )])));
        send(&mut a, Message::Fix);
        assert_eq!(a.busy, Some(Action::Repair));
    }

    #[test]
    fn skip_fixes_the_rest_without_the_boot_loader() {
        let checks = vec![
            (Check::ServiceRunning, State::Problem),
            (Check::PowerAccess, State::Problem),
        ];
        assert!(skip_offered(&checks));
        assert!(!skip_offered(&[(Check::PowerAccess, State::Problem)]));
        assert!(!skip_offered(&[
            (Check::PowerAccess, State::Problem),
            (Check::PowerTable, State::Problem),
        ]));
        let mut a = app();
        a.dialog = Some(Dialog::Repair(Some(checks.clone())));
        send(&mut a, Message::Fix);
        assert_eq!(a.dialog, Some(Dialog::AllowPowerLimits(checks.clone())));
        send(&mut a, Message::SkipPowerLimits);
        assert_eq!(a.busy, Some(Action::Repair));
        assert_eq!(a.dialog, Some(Dialog::Repair(Some(checks))));
    }

    #[test]
    fn renamed_pinned_profile_cannot_be_deleted() {
        let mut a = app();
        send(&mut a, Message::New);
        send(
            &mut a,
            Message::Status(Ok(sample_status(Mode::Manual, "custom-1"))),
        );
        send(&mut a, Message::StartRename("custom-1".into()));
        send(&mut a, Message::RenameText("Gaming".into()));
        send(&mut a, Message::RenameCommit);
        assert_eq!(a.pinned_message("gaming"), Some(PINNED_MESSAGE));
        send(&mut a, Message::Delete("gaming".into()));
        assert!(a.config().unwrap().profiles.contains_key("gaming"));
        assert_eq!(a.notice.as_deref(), Some(PINNED_MESSAGE));
    }

    #[test]
    fn tab_switch_clears_notice_except_during_uninstall() {
        let mut a = app();
        a.notice = Some("Saved".into());
        send(&mut a, Message::Tab(Tab::Profiles));
        assert_eq!(a.notice, None);

        a.busy = Some(Action::Uninstall);
        a.notice = Some(UNINSTALL_RUNNING.into());
        send(&mut a, Message::Tab(Tab::Status));
        assert_eq!(a.notice.as_deref(), Some(UNINSTALL_RUNNING));
    }

    #[test]
    fn deleting_profile_cancels_pending_typed_value() {
        let mut a = app();
        send(&mut a, Message::New);
        send(&mut a, Message::Select("custom-1".into()));
        send(
            &mut a,
            Message::ValueText(ValueKey::Field(Field::PowerLimit), "99".into()),
        );
        send(&mut a, Message::Delete("custom-1".into()));
        assert_eq!(a.selected, "balanced");
        assert_eq!(a.value_edit, None);
        send(&mut a, Message::SensorTick);
        assert_eq!(balanced(&a).stapm_w, 15);
    }

    #[test]
    fn light_theme_contrast_and_surfaces() {
        let mut a = app();
        a.prefs.theme = ThemePref::Light;
        let light = a.theme();
        let light_ext = light.extended_palette();
        assert!(!light_ext.is_dark);

        let light_surfaces = crate::widgets::surfaces(&light);
        assert_eq!(light_surfaces.panel, Color::WHITE);
        assert_eq!(
            light.palette().background,
            Color::from_rgb8(0xf6, 0xf6, 0xf6)
        );
        assert_eq!(light.palette().text, Color::from_rgb8(0x3b, 0x3f, 0x46));
        assert_eq!(light.palette().primary, Color::from_rgb8(0xff, 0x94, 0x42));
        assert_eq!(light_ext.background.strong.color, light_surfaces.border);
        assert_eq!(light_ext.primary.base.text, Color::WHITE);

        a.prefs.theme = ThemePref::Dark;
        let dark = a.theme();
        assert!(dark.extended_palette().is_dark);
    }
}
