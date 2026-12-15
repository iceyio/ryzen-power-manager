//! Window state and the update logic: draft edits, live readings, mode
//! changes and saving.

use crate::edit::{self, EditError, Field};
use crate::monitor::{self, History};
use crate::prefs::{self, Prefs, ThemePref};
use crate::save::{self, SaveOutcome};
use iced::futures::channel::oneshot;
use iced::theme::Palette;
use iced::{Color, Subscription, Task, Theme, keyboard, system, time, window};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tdp_core::config::{Config, Profile, is_generated};
use tdp_core::cpu::CpuClass;
use tdp_core::envelope::Envelope;
use tdp_core::ipc::{Request, Response, Status, call};
use tdp_core::mode::Mode;
use tdp_core::validate::validate_for_cpu;

pub const PINNED_MESSAGE: &str = "Used as the profile in manual mode";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Status,
    Profiles,
    Settings,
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

pub struct App {
    pub tab: Tab,
    pub prefs: Prefs,
    pub system_dark: bool,
    pub loaded: Result<Loaded, String>,
    /// Some only while it differs from the loaded config.
    pub draft: Option<Config>,
    pub selected: String,
    /// (old name, text field)
    pub renaming: Option<(String, String)>,
    pub status: Result<Status, String>,
    pub temp: History,
    pub power: History,
    pub notice: Option<String>,
    pub saving: bool,
    pub confirm_close: bool,
    prefs_path: Option<PathBuf>,
    k10temp: Option<PathBuf>,
    /// A pinned profile that was renamed: pin the new name after saving.
    repin: Option<String>,
    class: CpuClass,
    config_path: PathBuf,
    close_id: Option<window::Id>,
}

#[derive(Debug, Clone)]
pub enum Message {
    Tab(Tab),
    TempTick,
    StatusTick,
    InfoTick,
    Status(Result<Status, String>),
    Info(Result<Status, String>),
    ModeAuto,
    ModeManual,
    PickManual(String),
    Select(String),
    New,
    StartRename(String),
    RenameText(String),
    RenameCommit,
    RenameCancel,
    Delete(String),
    Reset,
    SetField(Field, u32),
    SetAc(String),
    SetBattery(String),
    SetLowBattery(Option<String>),
    SetLowPercent(u8),
    SetReapply(u64),
    SetDefaultMode(Mode),
    SetTheme(ThemePref),
    SystemTheme(iced::theme::Mode),
    Discard,
    Save,
    Saved(SaveOutcome),
    Reload,
    CloseRequested(window::Id),
    ConfirmClose(bool),
}

/// The daemon request a mode control sends.
pub fn mode_request(m: &Message, status: &Status) -> Option<Request> {
    match m {
        Message::ModeAuto => Some(Request::Auto),
        Message::ModeManual => Some(Request::Set {
            profile: status.active_profile.clone(),
        }),
        Message::PickManual(p) => Some(Request::Set { profile: p.clone() }),
        _ => None,
    }
}

/// The rename field's widget id, so it can take focus.
pub const RENAME_ID: &str = "rename";

/// Esc cancels a rename. The focused text field captures Esc, so this looks
/// at captured events too.
#[expect(
    clippy::needless_pass_by_value,
    reason = "event::listen_with fixes the signature"
)]
fn escape_cancels(
    event: iced::Event,
    _status: iced::event::Status,
    _window: window::Id,
) -> Option<Message> {
    match event {
        iced::Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Named(keyboard::key::Named::Escape),
            ..
        }) => Some(Message::RenameCancel),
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
fn off_thread<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> impl Future<Output = T> {
    let (tx, rx) = oneshot::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    async move { rx.await.expect("worker thread finished without a result") }
}

fn daemon(req: &Request) -> Result<Status, String> {
    match call(Path::new(tdp_core::DEFAULT_SOCKET_PATH), req) {
        Ok(Response::Status(s)) => Ok(s),
        Ok(Response::Error { message }) => Err(message),
        Ok(_) => Err("unexpected reply from the daemon".into()),
        Err(e) => Err(e.to_string()),
    }
}

fn ask_daemon(req: Request, reply: fn(Result<Status, String>) -> Message) -> Task<Message> {
    Task::perform(off_thread(move || daemon(&req)), reply)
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
            renaming: None,
            status: Err("Connecting to the daemon".into()),
            temp: History::new(monitor::TEMP_SAMPLES),
            power: History::new(monitor::POWER_SAMPLES),
            notice: None,
            saving: false,
            confirm_close: false,
            prefs_path,
            k10temp,
            repin: None,
            class,
            config_path: PathBuf::from(tdp_core::DEFAULT_CONFIG_PATH),
            close_id: None,
        }
    }

    #[cfg(test)]
    fn for_test(loaded: Loaded, prefs_path: PathBuf) -> Self {
        Self::new(Ok(loaded), Some(prefs_path), None, CpuClass::U)
    }

    pub fn boot() -> (Self, Task<Message>) {
        let class = tdp_core::cpu::detect().map_or(CpuClass::Unknown, |c| c.class);
        let prefs_path = prefs::prefs_path(
            std::env::var_os("XDG_CONFIG_HOME").as_deref(),
            std::env::var_os("HOME").as_deref(),
        );
        let k10temp = monitor::find_k10temp(Path::new(monitor::HWMON_ROOT));
        let loaded = load(Path::new(tdp_core::DEFAULT_CONFIG_PATH), class);
        let app = Self::new(loaded, prefs_path, k10temp, class);
        let start = Task::batch([
            system::theme().map(Message::SystemTheme),
            Task::done(Message::StatusTick),
            Task::done(Message::InfoTick),
            Task::done(Message::TempTick),
        ]);
        (app, start)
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

    /// Saving rewrites the file, so comments added by hand would be lost.
    pub fn needs_comment_warning(&self) -> bool {
        self.is_dirty() && self.loaded.as_ref().is_ok_and(|l| !is_generated(&l.text))
    }

    /// Why `name` can't be deleted while the daemon has it pinned. Deleting
    /// it would make the daemon quietly switch to auto mode.
    pub fn pinned_message(&self, name: &str) -> Option<&'static str> {
        self.status
            .as_ref()
            .is_ok_and(|s| s.mode == Mode::Manual && s.active_profile == name)
            .then_some(PINNED_MESSAGE)
    }

    pub fn active_profile(&self) -> Option<&Profile> {
        let s = self.status.as_ref().ok()?;
        self.loaded
            .as_ref()
            .ok()?
            .cfg
            .profiles
            .get(&s.active_profile)
    }

    pub fn theme(&self) -> Theme {
        let dark = match self.prefs.theme {
            ThemePref::System => self.system_dark,
            ThemePref::Light => false,
            ThemePref::Dark => true,
        };
        let (name, background, text, primary) = if dark {
            (
                "Ryzen Dark",
                [0x1c, 0x1d, 0x20],
                [0xec, 0xec, 0xec],
                [0xff, 0x64, 0x00],
            )
        } else {
            (
                "Ryzen Light",
                [0xf6, 0xf6, 0xf6],
                [0x19, 0x19, 0x19],
                [0xe6, 0x5a, 0x00],
            )
        };
        Theme::custom(
            name,
            Palette {
                background: hex(background),
                text: hex(text),
                primary: hex(primary),
                success: Color::from_rgb8(0x0a, 0xac, 0x23),
                warning: Color::from_rgb8(0xfb, 0xb3, 0x15),
                danger: Color::from_rgb8(0xdc, 0x3c, 0x3d),
            },
        )
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let mut subs = vec![
            time::every(Duration::from_secs(1)).map(|_| Message::TempTick),
            time::every(Duration::from_secs(2)).map(|_| Message::StatusTick),
            system::theme_changes().map(Message::SystemTheme),
            window::close_requests().map(Message::CloseRequested),
        ];
        if self.renaming.is_some() {
            subs.push(iced::event::listen_with(escape_cancels));
        }
        // ryzenadj --info runs as root in the daemon; only ask while visible.
        if self.tab == Tab::Status {
            subs.push(time::every(Duration::from_secs(5)).map(|_| Message::InfoTick));
        }
        Subscription::batch(subs)
    }

    /// Applies one edit to the draft. The draft is dropped again when it
    /// matches the loaded config.
    fn edit<T>(&mut self, f: impl FnOnce(&mut Config) -> Result<T, EditError>) -> Option<T> {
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

    fn info(&mut self, s: &Status) {
        let Some(info) = &s.info else { return };
        let now = Instant::now();
        if let Some(p) = monitor::power_from_info(info) {
            self.power.push(now, p);
        }
        if self.k10temp.is_none()
            && let Some(t) = monitor::temp_from_info(info)
        {
            self.temp.push(now, t);
        }
    }

    fn save(&mut self) -> Task<Message> {
        let (Ok(loaded), Some(draft)) = (&self.loaded, &self.draft) else {
            return Task::none();
        };
        if self.saving {
            return Task::none();
        }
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
        if *outcome != SaveOutcome::Saved {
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
            Message::RenameCancel => self.renaming = None,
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
                let sel = self.selected.clone();
                self.edit(|c| edit::reset(c, &sel));
            }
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

    pub fn update(&mut self, m: Message) -> Task<Message> {
        match m {
            Message::StartRename(name) => {
                self.renaming = Some((name.clone(), name));
                return iced::widget::operation::focus(RENAME_ID);
            }
            Message::Tab(t) => {
                self.tab = t;
                // Power is only read on Status; read it now, not in 5 s.
                if t == Tab::Status {
                    return Task::done(Message::InfoTick);
                }
            }
            Message::TempTick => {
                if let Some(t) = self.k10temp.as_deref().and_then(monitor::read_temp_c) {
                    self.temp.push(Instant::now(), t);
                }
            }
            Message::StatusTick => {
                return ask_daemon(Request::Status { info: false }, Message::Status);
            }
            Message::InfoTick => return ask_daemon(Request::Status { info: true }, Message::Info),
            Message::Status(r) => self.status = r,
            Message::Info(r) => {
                if let Ok(s) = &r {
                    self.info(s);
                }
                self.status = r;
            }
            Message::ModeAuto | Message::ModeManual | Message::PickManual(_) => {
                if let Some(req) = self.status.as_ref().ok().and_then(|s| mode_request(&m, s)) {
                    return ask_daemon(req, Message::Status);
                }
            }
            m @ (Message::Select(_)
            | Message::New
            | Message::RenameText(_)
            | Message::RenameCommit
            | Message::RenameCancel
            | Message::Delete(_)
            | Message::Reset
            | Message::SetField(..)) => self.update_profile(m),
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
            Message::SetTheme(t) => {
                self.prefs.theme = t;
                if let Some(path) = &self.prefs_path
                    && let Err(e) = prefs::save(path, &self.prefs)
                {
                    self.notice = Some(format!("Cannot save the theme: {e}"));
                }
            }
            Message::SystemTheme(mode) => self.system_dark = mode == iced::theme::Mode::Dark,
            Message::Discard => {
                self.draft = None;
                self.renaming = None;
                self.repin = None;
                self.notice = None;
            }
            Message::Save => return self.save(),
            Message::Saved(outcome) => return self.saved(&outcome),
            Message::Reload => {
                self.reload();
                self.repin = None;
                self.notice = None;
            }
            Message::CloseRequested(id) => {
                if !self.is_dirty() {
                    return window::close(id);
                }
                self.close_id = Some(id);
                self.confirm_close = true;
            }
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
    use tdp_core::ryzenadj::parse_info;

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
        }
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
    fn mode_requests() {
        let s = sample_status(Mode::Auto, "balanced");
        assert_eq!(
            mode_request(&Message::ModeManual, &s),
            Some(Request::Set {
                profile: "balanced".into()
            })
        );
        assert_eq!(mode_request(&Message::ModeAuto, &s), Some(Request::Auto));
        assert_eq!(
            mode_request(&Message::PickManual("turbo".into()), &s),
            Some(Request::Set {
                profile: "turbo".into()
            })
        );
        assert_eq!(mode_request(&Message::Discard, &s), None);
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
    fn escape_cancels_rename_even_when_the_field_has_it() {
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
                escape_cancels(esc.clone(), status, id),
                Some(Message::RenameCancel)
            ));
        }
        let a = press(keyboard::Key::Character("a".into()));
        assert!(escape_cancels(a, iced::event::Status::Ignored, id).is_none());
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
        send(&mut a, Message::Info(Err("daemon not running".into())));
        assert_eq!(a.power.latest(), None);
    }

    #[test]
    fn info_temperature_used_without_k10temp() {
        let mut a = app();
        let mut s = sample_status(Mode::Auto, "balanced");
        s.info = Some(parse_info(
            "| SOCKET POWER | 4.5 | |\n| THM VALUE CORE | 61.0 | |\n",
        ));
        send(&mut a, Message::Info(Ok(s)));
        assert_eq!((a.temp.latest(), a.power.latest()), (Some(61.0), Some(4.5)));
    }

    #[test]
    fn comment_warning_only_for_hand_written_files() {
        let mut a = app();
        send(&mut a, Message::SetReapply(120));
        assert!(a.needs_comment_warning());
        let rendered = render(&Config::parse(DEFAULT_CONFIG_TOML).unwrap());
        let mut b = app_with(&rendered, "rendered");
        assert!(!b.needs_comment_warning());
        send(&mut b, Message::SetReapply(120));
        assert!(!b.needs_comment_warning());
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
}
