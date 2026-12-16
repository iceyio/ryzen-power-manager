//! Daemon state and policy: what to apply, when, and request handling.
//! Inputs (time, AC state, suspended time) are passed in so tests can drive it.

use crate::state;
use anyhow::Context;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tdp_core::backend::{Backend, BackendError};
use tdp_core::config::Config;
use tdp_core::cpu::Cpu;
use tdp_core::ipc::{ApplyRecord, ProfileSummary, Request, Response, Status};
use tdp_core::mode::{LOW_BATTERY_HYSTERESIS, ModeState};
use tdp_core::resume::ResumeDetector;
use tdp_core::ryzenadj::{Info, build_args};
use tdp_core::sensors::{self, History};
use tdp_core::validate::validate_for_cpu;

/// A suspended-time jump at least this large counts as a resume.
const RESUME_THRESHOLD: Duration = Duration::from_secs(1);
/// Some firmware resets the limits a few seconds after resume, so the profile
/// is applied again this long after the immediate post-resume apply.
const RESUME_FOLLOWUP: Duration = Duration::from_secs(10);
/// `ryzenadj --info` results are reused for this long, so clients cannot make
/// the daemon run ryzenadj as root on every request.
const INFO_CACHE: Duration = Duration::from_secs(5);
/// Client requests run ryzenadj at most this often. Requests that come
/// sooner are applied on a later tick, so a client looping `tdpctl reapply`
/// cannot hammer the SMU.
const MIN_REQUEST_APPLY_GAP: Duration = Duration::from_secs(2);
/// A failed apply is retried once after this long instead of waiting for the
/// next periodic apply. Later failures wait for the interval, so a broken
/// setup does not flood the journal.
const RETRY_AFTER_FAILURE: Duration = Duration::from_secs(10);
/// How often power usage is read for the GUI's graph (runs `ryzenadj --info`).
const POWER_SAMPLE_INTERVAL: Duration = INFO_CACHE;
/// Five minutes of temperature at one sample per 2 s tick.
const TEMP_HISTORY: usize = 150;
/// Five minutes of power usage at one sample every 5 s.
const POWER_HISTORY: usize = 60;
/// Five minutes of CPU clock and usage at one sample per 2 s tick.
const CLOCK_HISTORY: usize = 150;
const USAGE_HISTORY: usize = 150;

pub struct Daemon {
    config_path: PathBuf,
    state_path: PathBuf,
    cfg: Config,
    cpu: Cpu,
    state: ModeState,
    /// Kept in state.json with the mode; see `state::Saved`.
    stock_governor: Option<String>,
    last_undervolt: Option<i32>,
    backend: Box<dyn Backend>,
    dry_run: bool,
    on_ac: Option<bool>,
    /// Auto mode on battery is below `low_battery_percent` (with hysteresis).
    low_battery: bool,
    resume: ResumeDetector,
    last_apply: Option<ApplyRecord>,
    last_apply_at: Option<Instant>,
    resume_followup_at: Option<Instant>,
    info_cache: Option<(Instant, Result<Info, String>)>,
    /// Reason of a client request whose apply was deferred.
    pending_apply: Option<String>,
    retry_at: Option<Instant>,
    /// The last ryzenadj call hung and was killed. Until one succeeds, client
    /// requests do not run it, so clients queued on the single event-loop
    /// thread wait for at most one hung call, within their timeout.
    backend_hung: bool,
    temp_history: History,
    power_history: History,
    clock_history: History,
    usage_history: History,
    last_power_sample: Option<Instant>,
}

impl Daemon {
    /// Loads and validates the config and loads saved state. Applies nothing.
    pub fn new(
        config_path: PathBuf,
        state_path: PathBuf,
        cpu: Cpu,
        backend: Box<dyn Backend>,
        dry_run: bool,
    ) -> anyhow::Result<Self> {
        let cfg = load_config(&config_path, &cpu)?;
        let saved = state::load(&state_path);
        let (stock_governor, last_undervolt) = saved.as_ref().map_or((None, None), |s| {
            (s.stock_governor.clone(), s.last_undervolt)
        });
        let mut st = saved.map_or_else(|| ModeState::initial(&cfg.daemon), |s| s.mode);
        if st.reconcile(&cfg) {
            log::warn!("saved profile no longer exists; switching to auto mode");
        }
        Ok(Self {
            config_path,
            state_path,
            cfg,
            cpu,
            state: st,
            stock_governor,
            last_undervolt,
            backend,
            dry_run,
            on_ac: None,
            low_battery: false,
            resume: ResumeDetector::new(RESUME_THRESHOLD),
            last_apply: None,
            last_apply_at: None,
            resume_followup_at: None,
            info_cache: None,
            pending_apply: None,
            retry_at: None,
            backend_hung: false,
            temp_history: History::new(TEMP_HISTORY),
            power_history: History::new(POWER_HISTORY),
            clock_history: History::new(CLOCK_HISTORY),
            usage_history: History::new(USAGE_HISTORY),
            last_power_sample: None,
        })
    }

    /// Records the first observations and applies the starting profile.
    pub fn start(
        &mut self,
        now: Instant,
        on_ac: Option<bool>,
        battery: Option<u8>,
        suspended: Duration,
    ) {
        self.on_ac = on_ac;
        self.low_battery = self.is_low_battery(battery);
        self.resume.observe(suspended);
        self.apply("startup", now);
    }

    /// One event-loop tick: reapply on resume (and again shortly after), AC
    /// change, low-battery change or interval.
    pub fn tick(
        &mut self,
        now: Instant,
        on_ac: Option<bool>,
        battery: Option<u8>,
        suspended: Duration,
    ) {
        let resumed = self.resume.observe(suspended);
        let ac_changed = on_ac != self.on_ac;
        self.on_ac = on_ac;
        let low = self.is_low_battery(battery);
        let low_changed = low != self.low_battery;
        self.low_battery = low;
        let interval = Duration::from_secs(self.cfg.daemon.reapply_interval_secs);
        let due = self
            .last_apply_at
            .is_none_or(|t| now.duration_since(t) >= interval);
        let followup_due = self.resume_followup_at.is_some_and(|t| now >= t);
        let retry_due = self.retry_at.is_some_and(|t| now >= t);
        let pending = if self.too_soon(now) {
            None
        } else {
            self.pending_apply.clone()
        };
        let reason = if resumed {
            self.resume_followup_at = Some(now + RESUME_FOLLOWUP);
            "resume"
        } else if ac_changed {
            "ac change"
        } else if low_changed {
            if low { "low battery" } else { "battery level" }
        } else if followup_due {
            self.resume_followup_at = None;
            "resume follow-up"
        } else if retry_due {
            "retry"
        } else if let Some(r) = &pending {
            r
        } else if due {
            "periodic"
        } else {
            return;
        };
        self.apply(reason, now);
    }

    /// Records readings for the GUI's graphs, so they survive closing the
    /// window. `temp_c` comes from k10temp; without it the temperature is
    /// taken from ryzenadj's info table along with power usage.
    pub fn sample(
        &mut self,
        now: Instant,
        temp_c: Option<f32>,
        clock_ghz: Option<f32>,
        usage_pct: Option<f32>,
    ) {
        if let Some(t) = temp_c {
            self.temp_history.push(now, t);
        }
        if let Some(c) = clock_ghz {
            self.clock_history.push(now, c);
        }
        if let Some(u) = usage_pct {
            self.usage_history.push(now, u);
        }
        let due = self
            .last_power_sample
            .is_none_or(|t| now.duration_since(t) >= POWER_SAMPLE_INTERVAL);
        if !due {
            return;
        }
        self.last_power_sample = Some(now);
        let Ok(info) = self.info(now) else { return };
        if let Some(p) = sensors::power_from_info(&info) {
            self.power_history.push(now, p);
        }
        // No let-chains here: tdpd builds on Rust 1.85.
        if temp_c.is_none() {
            if let Some(t) = sensors::temp_from_info(&info) {
                self.temp_history.push(now, t);
            }
        }
    }

    pub fn handle(&mut self, req: Request, now: Instant) -> Response {
        match req {
            Request::Status { info } => Response::Status(self.status(info, now)),
            Request::List => Response::Profiles {
                profiles: self.profiles(),
            },
            Request::Set { profile } => {
                if !self.cfg.profiles.contains_key(&profile) {
                    let names: Vec<&str> = self.cfg.profiles.keys().map(String::as_str).collect();
                    return error(format!(
                        "unknown profile '{profile}'; available: {}",
                        names.join(", ")
                    ));
                }
                self.set_state(ModeState::manual(profile));
                self.request_apply("manual", now);
                Response::Status(self.status(false, now))
            }
            Request::Auto => {
                self.set_state(ModeState::auto());
                self.request_apply("auto", now);
                Response::Status(self.status(false, now))
            }
            Request::Reapply => {
                self.request_apply("requested", now);
                Response::Status(self.status(false, now))
            }
            Request::History => Response::History {
                temp: self.temp_history.points(now),
                power: self.power_history.points(now),
                clock: self.clock_history.points(now),
                usage: self.usage_history.points(now),
            },
            Request::Reload => match load_config(&self.config_path, &self.cpu) {
                Ok(cfg) => {
                    self.cfg = cfg;
                    let mut st = self.state.clone();
                    if st.reconcile(&self.cfg) {
                        log::warn!("pinned profile was removed; switching to auto mode");
                    }
                    self.set_state(st);
                    log::info!("config reloaded");
                    self.request_apply("reload", now);
                    Response::Status(self.status(false, now))
                }
                Err(e) => {
                    log::warn!("reload rejected, keeping current config: {e:#}");
                    error(format!("reload rejected, keeping current config:\n{e:#}"))
                }
            },
        }
    }

    fn set_state(&mut self, st: ModeState) {
        if st != self.state {
            self.state = st;
            self.save_state();
        }
    }

    fn save_state(&self) {
        let saved = state::Saved {
            mode: self.state.clone(),
            stock_governor: self.stock_governor.clone(),
            last_undervolt: self.last_undervolt,
        };
        if let Err(e) = state::save(&self.state_path, &saved) {
            log::warn!("cannot save {}: {e}", self.state_path.display());
        }
    }

    fn target(&self) -> &str {
        self.state
            .target(&self.cfg.daemon, self.on_ac, self.low_battery)
    }

    /// Whether the low-battery profile applies, given the battery charge.
    /// An unreadable charge keeps the current answer.
    fn is_low_battery(&self, battery: Option<u8>) -> bool {
        let Some(limit) = self.cfg.daemon.low_battery_percent else {
            return false;
        };
        if self.on_ac != Some(false) {
            return false;
        }
        let limit = if self.low_battery {
            limit + LOW_BATTERY_HYSTERESIS
        } else {
            limit
        };
        battery.map_or(self.low_battery, |pct| pct <= limit)
    }

    fn too_soon(&self, now: Instant) -> bool {
        self.last_apply_at
            .is_some_and(|t| now.duration_since(t) < MIN_REQUEST_APPLY_GAP)
    }

    /// Applies now, or defers to a later tick if the last apply was too recent
    /// or ryzenadj hung.
    fn request_apply(&mut self, reason: &str, now: Instant) {
        if self.too_soon(now) || self.backend_hung {
            self.pending_apply = Some(reason.to_string());
        } else {
            self.apply(reason, now);
        }
    }

    fn apply(&mut self, reason: &str, now: Instant) {
        let name = self.target().to_string();
        // Validation guarantees the target profile exists.
        let args = build_args(
            &self.cfg.profiles[&name],
            self.cfg.advanced.allow_soc_limits,
        );
        let result = self.backend.apply(&args);
        self.backend_hung = matches!(result, Err(BackendError::Timeout(_)));
        let previous_ok = self.last_apply.as_ref().is_none_or(|a| a.error.is_none());
        self.retry_at = (result.is_err() && previous_ok).then(|| now + RETRY_AFTER_FAILURE);
        match &result {
            // Periodic applies succeed every minute; keep them out of the journal.
            Ok(()) if reason == "periodic" => log::debug!("applied '{name}' ({reason})"),
            Ok(()) => log::info!("applied '{name}' ({reason})"),
            Err(e) => log::error!("applying '{name}' ({reason}) failed: {e}"),
        }
        self.last_apply = Some(ApplyRecord {
            profile: name,
            reason: reason.to_string(),
            at_unix: tdp_core::now_unix(),
            error: result.err().map(|e| e.to_string()),
            ..Default::default()
        });
        self.last_apply_at = Some(now);
        // Live values read before this apply are out of date.
        self.info_cache = None;
        self.pending_apply = None;
    }

    fn status(&mut self, with_info: bool, now: Instant) -> Status {
        let (info, info_error) = if with_info {
            match self.info(now) {
                Ok(i) => (Some(i), None),
                Err(e) => (None, Some(e)),
            }
        } else {
            (None, None)
        };
        Status {
            mode: self.state.mode,
            active_profile: self.target().to_string(),
            on_ac: self.on_ac,
            cpu_model: self.cpu.model.clone(),
            cpu_class: self.cpu.class,
            dry_run: self.dry_run,
            last_apply: self.last_apply.clone(),
            apply_pending: self.pending_apply.is_some(),
            info,
            info_error,
            cpu_family: None,
            capabilities: tdp_core::ipc::Capabilities::default(),
            stock_governor: self.stock_governor.clone(),
            locks: std::collections::BTreeMap::new(),
            power_access: None,
        }
    }

    fn info(&mut self, now: Instant) -> Result<Info, String> {
        if self.backend_hung {
            return Err("ryzenadj timed out on its last run; live values are skipped until an apply succeeds".into());
        }
        match &self.info_cache {
            Some((at, cached)) if now.duration_since(*at) < INFO_CACHE => cached.clone(),
            _ => {
                let fresh = self.backend.info();
                self.backend_hung = matches!(fresh, Err(BackendError::Timeout(_)));
                let fresh = fresh.map_err(|e| e.to_string());
                self.info_cache = Some((now, fresh.clone()));
                fresh
            }
        }
    }

    fn profiles(&self) -> Vec<ProfileSummary> {
        let active = self.target();
        self.cfg
            .profiles
            .iter()
            .map(|(name, p)| ProfileSummary {
                name: name.clone(),
                stapm_w: p.stapm_w,
                slow_w: p.slow_w,
                fast_w: p.fast_w,
                temp_c: p.temp_c,
                active: name == active,
            })
            .collect()
    }
}

fn error(message: String) -> Response {
    Response::Error { message }
}

fn load_config(path: &std::path::Path, cpu: &Cpu) -> anyhow::Result<Config> {
    let cfg = Config::load(path)?;
    validate_for_cpu(&cfg, cpu.class)
        .with_context(|| format!("invalid config {}", path.display()))?;
    Ok(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use tdp_core::config::DEFAULT_CONFIG_TOML;
    use tdp_core::cpu::CpuClass;
    use tdp_core::mode::Mode;

    #[derive(Clone, Default)]
    struct Mock {
        calls: Arc<Mutex<Vec<Vec<String>>>>,
        info_calls: Arc<AtomicUsize>,
        fail: Arc<AtomicBool>,
        /// Stands in for a ryzenadj that hung and was killed.
        hang: Arc<AtomicBool>,
        /// `--info` output; `None` makes info fail.
        info_text: Arc<Mutex<Option<String>>>,
    }

    impl Backend for Mock {
        fn apply(&mut self, args: &[String]) -> Result<(), BackendError> {
            self.calls.lock().unwrap().push(args.to_vec());
            if self.hang.load(Ordering::SeqCst) {
                return Err(BackendError::Timeout(Duration::from_secs(10)));
            }
            if self.fail.load(Ordering::SeqCst) {
                return Err(BackendError::Failed {
                    status: "exit status: 1".into(),
                    stderr: "boom".into(),
                });
            }
            Ok(())
        }
        fn info(&mut self) -> Result<Info, BackendError> {
            self.info_calls.fetch_add(1, Ordering::SeqCst);
            match &*self.info_text.lock().unwrap() {
                Some(t) => Ok(tdp_core::ryzenadj::parse_info(t)),
                None => Err(BackendError::InfoUnavailable("mock".into())),
            }
        }
    }

    impl Mock {
        fn take(&self) -> Vec<String> {
            let mut c = self.calls.lock().unwrap();
            let stapm: Vec<String> = c.iter().map(|a| a[0].clone()).collect();
            c.clear();
            stapm
        }
    }

    struct Env {
        dir: PathBuf,
        mock: Mock,
    }

    impl Env {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("tdpd-test-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("config.toml"), DEFAULT_CONFIG_TOML).unwrap();
            Self {
                dir,
                mock: Mock::default(),
            }
        }

        fn daemon(&self) -> anyhow::Result<Daemon> {
            Daemon::new(
                self.dir.join("config.toml"),
                self.dir.join("state.json"),
                Cpu {
                    model: "AMD Ryzen 5 3500U".into(),
                    class: CpuClass::U,
                },
                Box::new(self.mock.clone()),
                false,
            )
        }
    }

    impl Drop for Env {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    const BALANCED: &str = "--stapm-limit=15000";
    const SILENT: &str = "--stapm-limit=8000";
    const TURBO: &str = "--stapm-limit=25000";
    const S0: Duration = Duration::from_secs(0);

    fn status(r: Response) -> Status {
        match r {
            Response::Status(s) => s,
            other => panic!("expected status, got {other:?}"),
        }
    }

    #[test]
    fn startup_applies_power_source_profile() {
        let env = Env::new("startup");
        let mut d = env.daemon().unwrap();
        d.start(Instant::now(), Some(false), None, S0);
        assert_eq!(env.mock.take(), [SILENT]);
        let s = status(d.handle(Request::Status { info: true }, Instant::now()));
        assert_eq!(s.active_profile, "silent");
        assert_eq!(s.last_apply.unwrap().reason, "startup");
        assert!(s.info_error.unwrap().contains("mock"));
    }

    #[test]
    fn reapplies_on_ac_change_resume_and_interval() {
        let env = Env::new("events");
        let mut d = env.daemon().unwrap();
        let t0 = Instant::now();
        d.start(t0, Some(true), None, S0);
        env.mock.take();

        d.tick(t0 + Duration::from_secs(2), Some(true), None, S0);
        assert!(env.mock.take().is_empty(), "nothing changed");

        d.tick(t0 + Duration::from_secs(4), Some(false), None, S0);
        assert_eq!(env.mock.take(), [SILENT], "unplugged");

        d.tick(
            t0 + Duration::from_secs(6),
            Some(false),
            None,
            Duration::from_secs(300),
        );
        assert_eq!(env.mock.take(), [SILENT], "resumed");

        let at = |s| {
            (
                t0 + Duration::from_secs(s),
                Some(false),
                Duration::from_secs(300),
            )
        };
        let (t, ac, sus) = at(16);
        d.tick(t, ac, None, sus);
        assert_eq!(env.mock.take(), [SILENT], "resume follow-up");

        let (t, ac, sus) = at(70);
        d.tick(t, ac, None, sus);
        assert!(env.mock.take().is_empty(), "54 s since last apply");
        let (t, ac, sus) = at(76);
        d.tick(t, ac, None, sus);
        assert_eq!(env.mock.take(), [SILENT], "periodic");
    }

    #[test]
    fn low_battery_switches_profile_with_hysteresis() {
        let env = Env::new("lowbat");
        let mut d = env.daemon().unwrap();
        d.cfg.daemon.battery_profile = "balanced".into();
        d.cfg.daemon.low_battery_percent = Some(20);
        d.cfg.daemon.low_battery_profile = Some("silent".into());
        let t0 = Instant::now();
        d.start(t0, Some(false), Some(50), S0);
        assert_eq!(env.mock.take(), [BALANCED]);

        let step = |d: &mut Daemon, secs: u64, ac: bool, pct: Option<u8>| {
            d.tick(t0 + Duration::from_secs(secs), Some(ac), pct, S0);
            env.mock.take()
        };
        assert!(
            step(&mut d, 2, false, Some(21)).is_empty(),
            "above the limit"
        );
        assert_eq!(
            step(&mut d, 4, false, Some(20)),
            [SILENT],
            "reached the limit"
        );
        assert_eq!(d.last_apply.as_ref().unwrap().reason, "low battery");
        assert!(
            step(&mut d, 6, false, Some(25)).is_empty(),
            "within hysteresis"
        );
        assert!(
            step(&mut d, 8, false, None).is_empty(),
            "unreadable keeps state"
        );
        assert_eq!(
            step(&mut d, 10, false, Some(26)),
            [BALANCED],
            "climbed past it"
        );
        assert_eq!(step(&mut d, 12, false, Some(19)), [SILENT]);
        assert_eq!(step(&mut d, 14, true, Some(19)), [BALANCED], "plugged in");
        assert_eq!(
            step(&mut d, 16, false, Some(19)),
            [SILENT],
            "unplugged while low"
        );

        let set = Request::Set {
            profile: "turbo".into(),
        };
        d.handle(set, t0 + Duration::from_secs(20));
        assert_eq!(env.mock.take(), [TURBO]);
        assert!(
            step(&mut d, 22, false, Some(5)).is_empty(),
            "manual ignores battery"
        );
    }

    #[test]
    fn resume_follow_up_fires_once_and_is_rescheduled_by_new_resumes() {
        let env = Env::new("followup");
        let mut d = env.daemon().unwrap();
        let t0 = Instant::now();
        d.start(t0, Some(true), None, S0);
        env.mock.take();
        let tick = |d: &mut Daemon, secs: u64, suspended: u64| {
            d.tick(
                t0 + Duration::from_secs(secs),
                Some(true),
                None,
                Duration::from_secs(suspended),
            );
            d.last_apply.as_ref().map(|a| a.reason.clone())
        };

        assert_eq!(tick(&mut d, 2, 100).as_deref(), Some("resume"));
        env.mock.take();
        tick(&mut d, 8, 100);
        assert!(env.mock.take().is_empty(), "6 s after resume: not yet");
        // A second resume before the follow-up pushes it back.
        assert_eq!(tick(&mut d, 10, 200).as_deref(), Some("resume"));
        env.mock.take();
        tick(&mut d, 14, 200);
        assert!(env.mock.take().is_empty(), "4 s after second resume");
        assert_eq!(tick(&mut d, 20, 200).as_deref(), Some("resume follow-up"));
        assert_eq!(env.mock.take(), [BALANCED]);
        tick(&mut d, 30, 200);
        assert!(env.mock.take().is_empty(), "follow-up fires only once");
    }

    #[test]
    fn samples_history_for_the_gui() {
        let env = Env::new("history");
        let mut d = env.daemon().unwrap();
        let t0 = Instant::now();
        d.start(t0, Some(true), None, S0);
        *env.mock.info_text.lock().unwrap() =
            Some("| SOCKET POWER | 4.5 | |\n| THM VALUE CORE | 61.0 | |\n".into());
        let calls = || env.mock.info_calls.load(Ordering::SeqCst);
        let at = |secs| t0 + Duration::from_secs(secs);

        d.sample(t0, Some(50.0), Some(2.1), Some(34.0));
        assert_eq!(calls(), 1, "first sample reads power");
        d.sample(at(2), Some(51.0), None, None);
        assert_eq!(calls(), 1, "power is read every 5 s");
        // Without k10temp the temperature comes from the info table.
        d.sample(at(6), None, Some(3.0), Some(80.0));
        assert_eq!(calls(), 2);

        let Response::History {
            temp,
            power,
            clock,
            usage,
        } = d.handle(Request::History, at(6))
        else {
            panic!("expected history");
        };
        let values = |v: &[(f32, f32)]| v.iter().map(|p| p.1).collect::<Vec<_>>();
        assert_eq!(values(&temp), [50.0, 51.0, 61.0]);
        assert_eq!(values(&power), [4.5, 4.5]);
        assert_eq!(values(&clock), [2.1, 3.0], "missing readings push nothing");
        assert_eq!(values(&usage), [34.0, 80.0]);
        assert!(
            (temp[0].0 - 6.0).abs() < 0.01,
            "ages are relative to the request"
        );
    }

    #[test]
    fn info_is_opt_in_and_cached() {
        let env = Env::new("info");
        let mut d = env.daemon().unwrap();
        let t0 = Instant::now();
        d.start(t0, Some(true), None, S0);
        let calls = || env.mock.info_calls.load(Ordering::SeqCst);

        let s = status(d.handle(Request::Status { info: false }, t0));
        assert_eq!((s.info, s.info_error, calls()), (None, None, 0));
        d.handle(
            Request::Set {
                profile: "turbo".into(),
            },
            t0,
        );
        d.handle(Request::Auto, t0);
        assert_eq!(calls(), 0, "commands do not run --info");

        let s = status(d.handle(Request::Status { info: true }, t0));
        assert!(s.info_error.unwrap().contains("mock"));
        d.handle(Request::Status { info: true }, t0 + Duration::from_secs(4));
        assert_eq!(calls(), 1, "cached for 5 s");
        d.handle(Request::Status { info: true }, t0 + Duration::from_secs(5));
        assert_eq!(calls(), 2, "refreshed after 5 s");

        let t = t0 + Duration::from_secs(6);
        d.handle(
            Request::Set {
                profile: "turbo".into(),
            },
            t,
        );
        d.handle(Request::Status { info: true }, t);
        assert_eq!(calls(), 3, "an apply invalidates the cache");
    }

    #[test]
    fn manual_pin_survives_power_changes_and_restart() {
        let env = Env::new("manual");
        let mut d = env.daemon().unwrap();
        let t0 = Instant::now();
        d.start(t0, Some(true), None, S0);
        let s = status(d.handle(
            Request::Set {
                profile: "turbo".into(),
            },
            t0 + Duration::from_secs(2),
        ));
        assert_eq!((s.mode, s.active_profile.as_str()), (Mode::Manual, "turbo"));
        d.tick(t0 + Duration::from_secs(4), Some(false), None, S0);
        assert_eq!(env.mock.take(), [BALANCED, TURBO, TURBO]);

        let mut d = env.daemon().unwrap();
        d.start(t0, Some(false), None, S0);
        assert_eq!(env.mock.take(), [TURBO], "state.json restored");

        let s = status(d.handle(Request::Auto, t0 + Duration::from_secs(2)));
        assert_eq!((s.mode, s.active_profile.as_str()), (Mode::Auto, "silent"));
        assert_eq!(env.mock.take(), [SILENT]);
    }

    #[test]
    fn rapid_requests_are_deferred_and_coalesced() {
        let env = Env::new("rapid");
        let mut d = env.daemon().unwrap();
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        d.start(t0, Some(true), None, S0);
        env.mock.take();

        let set = |profile: &str| Request::Set {
            profile: profile.into(),
        };
        assert!(!status(d.handle(set("turbo"), ms(2000))).apply_pending);
        assert_eq!(env.mock.take(), [TURBO]);

        let s = status(d.handle(set("silent"), ms(2500)));
        assert!(s.apply_pending);
        assert_eq!(s.active_profile, "silent");
        d.handle(Request::Reapply, ms(3000));
        d.handle(set("silent"), ms(3500));
        assert!(env.mock.take().is_empty(), "nothing applied within 2 s");

        d.tick(ms(3900), Some(true), None, S0);
        assert!(env.mock.take().is_empty(), "tick still too soon");
        d.tick(ms(4000), Some(true), None, S0);
        assert_eq!(env.mock.take(), [SILENT], "one deferred apply");
        assert!(!status(d.handle(Request::Status { info: false }, ms(4000))).apply_pending);
        d.tick(ms(6000), Some(true), None, S0);
        assert!(env.mock.take().is_empty(), "nothing left pending");
    }

    #[test]
    fn rejects_unknown_profile_without_applying() {
        let env = Env::new("unknown");
        let mut d = env.daemon().unwrap();
        d.start(Instant::now(), Some(true), None, S0);
        env.mock.take();
        let r = d.handle(
            Request::Set {
                profile: "ludicrous".into(),
            },
            Instant::now(),
        );
        assert!(
            matches!(r, Response::Error { message } if message.contains("available: balanced"))
        );
        assert_eq!(env.mock.take(), [] as [std::string::String; 0]);
    }

    #[test]
    fn reload_keeps_old_config_when_invalid() {
        let env = Env::new("reload");
        let mut d = env.daemon().unwrap();
        let t0 = Instant::now();
        d.start(t0, Some(true), None, S0);
        let t0 = t0 + Duration::from_secs(2);
        d.handle(
            Request::Set {
                profile: "turbo".into(),
            },
            t0,
        );
        env.mock.take();
        let t0 = t0 + Duration::from_secs(2);

        let path = env.dir.join("config.toml");
        std::fs::write(
            &path,
            DEFAULT_CONFIG_TOML.replace("stapm_w = 25", "stapm_w = 40"),
        )
        .unwrap();
        let r = d.handle(Request::Reload, t0);
        assert!(
            matches!(&r, Response::Error { message } if message.contains("profile 'turbo': stapm_w")),
            "{r:?}"
        );
        assert_eq!(env.mock.take(), [] as [std::string::String; 0]);

        // Valid reload that removes the pinned profile falls back to auto.
        let without_turbo = DEFAULT_CONFIG_TOML
            .split("[profiles.turbo]")
            .next()
            .unwrap();
        std::fs::write(&path, without_turbo).unwrap();
        let s = status(d.handle(Request::Reload, t0));
        assert_eq!(
            (s.mode, s.active_profile.as_str()),
            (Mode::Auto, "balanced")
        );
        assert_eq!(env.mock.take(), [BALANCED]);
    }

    #[test]
    fn records_apply_failures() {
        let env = Env::new("fail");
        env.mock.fail.store(true, Ordering::SeqCst);
        let mut d = env.daemon().unwrap();
        d.start(Instant::now(), Some(true), None, S0);
        let s = status(d.handle(Request::Status { info: false }, Instant::now()));
        assert!(s.last_apply.unwrap().error.unwrap().contains("boom"));
    }

    #[test]
    fn failed_apply_is_retried_once_soon() {
        let env = Env::new("retry");
        env.mock.fail.store(true, Ordering::SeqCst);
        let mut d = env.daemon().unwrap();
        let t0 = Instant::now();
        let tick = |d: &mut Daemon, secs: u64| {
            d.tick(t0 + Duration::from_secs(secs), Some(true), None, S0);
            env.mock.take()
        };
        d.start(t0, Some(true), None, S0);
        env.mock.take();
        assert!(tick(&mut d, 8).is_empty(), "not yet");
        assert_eq!(tick(&mut d, 10), [BALANCED], "retried 10 s later");
        assert_eq!(d.last_apply.as_ref().unwrap().reason, "retry");
        assert!(
            tick(&mut d, 20).is_empty(),
            "a failed retry waits for the interval"
        );
        assert_eq!(tick(&mut d, 70), [BALANCED], "periodic");

        // Once applies work again, a new failure gets a fresh retry.
        env.mock.fail.store(false, Ordering::SeqCst);
        assert_eq!(tick(&mut d, 130), [BALANCED]);
        env.mock.fail.store(true, Ordering::SeqCst);
        assert_eq!(tick(&mut d, 190), [BALANCED]);
        assert_eq!(tick(&mut d, 200), [BALANCED], "retry after new failure");
    }

    #[test]
    fn requests_do_not_run_ryzenadj_after_it_hung() {
        let env = Env::new("hang");
        let mut d = env.daemon().unwrap();
        let t0 = Instant::now();
        let at = |secs| t0 + Duration::from_secs(secs);
        d.start(t0, Some(true), None, S0);
        env.mock.take();

        env.mock.hang.store(true, Ordering::SeqCst);
        let set = |profile: &str| Request::Set {
            profile: profile.into(),
        };
        d.handle(set("turbo"), at(2));
        assert_eq!(env.mock.take(), [TURBO], "first request runs it and hangs");

        // Clients queued behind a hung call must not each wait for another one.
        let s = status(d.handle(set("silent"), at(14)));
        assert!(s.apply_pending);
        let s = status(d.handle(Request::Status { info: true }, at(14)));
        assert!(s.info_error.unwrap().contains("timed out"));
        assert!(env.mock.take().is_empty(), "requests deferred to the loop");
        assert_eq!(env.mock.info_calls.load(Ordering::SeqCst), 0);

        // The event loop still tries; a success lets requests run it again.
        env.mock.hang.store(false, Ordering::SeqCst);
        d.tick(at(16), Some(true), None, S0);
        assert_eq!(env.mock.take(), [SILENT]);
        d.handle(set("turbo"), at(18));
        assert_eq!(env.mock.take(), [TURBO]);
    }

    #[test]
    fn refuses_invalid_config_and_unsupported_cpu() {
        let env = Env::new("invalid");
        std::fs::write(
            env.dir.join("config.toml"),
            DEFAULT_CONFIG_TOML.replace("temp_c = 80", "temp_c = 99"),
        )
        .unwrap();
        let err = format!("{:#}", env.daemon().err().unwrap());
        assert!(err.contains("profile 'silent': temp_c"), "{err}");

        std::fs::write(env.dir.join("config.toml"), DEFAULT_CONFIG_TOML).unwrap();
        let desktop = Daemon::new(
            env.dir.join("config.toml"),
            env.dir.join("state.json"),
            Cpu {
                model: "AMD Ryzen 7 5800X".into(),
                class: CpuClass::Desktop,
            },
            Box::new(Mock::default()),
            false,
        );
        assert!(format!("{:#}", desktop.err().unwrap()).contains("force = true"));
    }

    #[test]
    fn list_marks_active_profile() {
        let env = Env::new("list");
        let mut d = env.daemon().unwrap();
        d.start(Instant::now(), Some(true), None, S0);
        let Response::Profiles { profiles } = d.handle(Request::List, Instant::now()) else {
            panic!("expected profiles");
        };
        let active: Vec<&str> = profiles
            .iter()
            .filter(|p| p.active)
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(active, ["balanced"]);
        assert_eq!(profiles.len(), 5);
    }
}
