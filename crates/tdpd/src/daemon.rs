//! Daemon state and policy: what to apply, when, and request handling.
//! Inputs (time, AC state, suspended time) are passed in so tests can drive it.

use crate::state;
use anyhow::Context;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tdp_core::access::PowerAccess;
use tdp_core::backend::{Backend, BackendError};
use tdp_core::config::{Config, Profile};
use tdp_core::cpu::Cpu;
use tdp_core::cpufreq::{self, CpuCaps, Setting};
use tdp_core::ipc::{ApplyRecord, Capabilities, ProfileSummary, Request, Response, Status};
use tdp_core::locks;
use tdp_core::mode::{LOW_BATTERY_HYSTERESIS, Mode, ModeState};
use tdp_core::resume::ResumeDetector;
use tdp_core::ryzenadj::{
    Feature, Info, build_args, encode_undervolt, extra_args, supports, undervolt_reset_arg,
};
use tdp_core::sensors::{self, History};
use tdp_core::validate::{CPU_CLOCK_MHZ, validate_for_cpu};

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
/// Apply reasons that only renew what firmware resets (limits and extra flags).
const LIMITS_ONLY: &[&str] = &["periodic", "retry", "resume follow-up"];
/// How often power usage is read for the GUI's graph (runs `ryzenadj --info`).
const POWER_SAMPLE_INTERVAL: Duration = INFO_CACHE;
/// How long sensor and power sampling stays active after a `Request::History`.
pub const HISTORY_LEASE: Duration = Duration::from_secs(15);
/// Five minutes of temperature at one sample per 2 s tick.
const TEMP_HISTORY: usize = 150;
/// Five minutes of power usage at one sample every 5 s.
const POWER_HISTORY: usize = 60;
/// Five minutes of CPU clock and usage at one sample per 2 s tick.
const CLOCK_HISTORY: usize = 150;
const USAGE_HISTORY: usize = 150;
const GPU_HISTORY: usize = 150;
const BATTERY_HISTORY: usize = 150;

/// Live sensor readings sampled on one daemon tick.
#[derive(Debug, Default, Clone, Copy)]
pub struct Sample {
    pub temp_c: Option<f32>,
    pub clock_ghz: Option<f32>,
    pub usage_pct: Option<f32>,
    pub gpu_usage_pct: Option<f32>,
    pub gpu_clock_ghz: Option<f32>,
    pub battery_w: Option<f32>,
}

/// What tdpd needs from the machine besides ryzenadj, so tests can fake it.
pub trait Host: Send {
    /// Where `sys/` and `etc/` live; `/` on a real system.
    fn root(&self) -> &Path;
    /// The units among `units` that `systemctl is-active` reports as active.
    fn active_units(&mut self, units: &[&str]) -> Vec<String>;
    fn power_access(&mut self) -> PowerAccess;
    /// A second AMD GPU is present, so the APU power limit means something.
    fn dgpu(&self) -> bool;
}

/// Tray-visible subset of daemon state, used to skip redundant push updates
/// on silent periodic reapplies.
#[derive(Clone, PartialEq, Eq)]
struct TrayKey {
    mode: Mode,
    active_profile: String,
    on_ac: Option<bool>,
    apply_pending: bool,
    last_apply_profile: Option<String>,
    last_apply_error: Option<String>,
    last_apply_extra_error: Option<String>,
    power_access: Option<PowerAccess>,
    profiles: Vec<ProfileSummary>,
}

// Independent flags, each its own piece of daemon state.
#[allow(clippy::struct_excessive_bools)]
pub struct Daemon {
    config_path: PathBuf,
    state_path: PathBuf,
    cfg: Config,
    cpu: Cpu,
    cpu_caps: CpuCaps,
    state: ModeState,
    /// Kept in state.json with the mode; see `state::Saved`.
    stock_governor: Option<String>,
    stock_power_mode: Option<String>,
    stock_energy_pref: Option<String>,
    stock_boost: Option<bool>,
    last_undervolt: Option<i32>,
    backend: Box<dyn Backend>,
    host: Box<dyn Host>,
    dry_run: bool,
    /// Chip family from `ryzenadj --info`, read after a successful limits call.
    family: Option<String>,
    /// The family is read on the next successful limits call: it is unknown,
    /// or a limits call failed since it was read.
    family_stale: bool,
    power_access: Option<PowerAccess>,
    locks: BTreeMap<Setting, String>,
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
    gpu_usage_history: History,
    gpu_clock: Option<(Instant, f32)>,
    battery_w_history: History,
    last_power_sample: Option<Instant>,
    history_until: Option<Instant>,
    last_tray_key: Option<TrayKey>,
}

impl Daemon {
    /// Loads and validates the config and loads saved state. Applies nothing.
    /// Fails only when the config can't be used on this CPU.
    pub fn new(
        config_path: PathBuf,
        state_path: PathBuf,
        cpu: Cpu,
        backend: Box<dyn Backend>,
        host: Box<dyn Host>,
        dry_run: bool,
    ) -> anyhow::Result<Self> {
        let cfg = load_config(&config_path, &cpu)?;
        let saved = state::load(&state_path);
        let saved = saved.unwrap_or_else(|| state::Saved {
            mode: ModeState::initial(&cfg.daemon),
            stock_governor: None,
            stock_power_mode: None,
            stock_energy_pref: None,
            stock_boost: None,
            last_undervolt: None,
        });
        let mut st = saved.mode;
        if st.reconcile(&cfg) {
            log::warn!("saved profile no longer exists; switching to auto mode");
        }
        let cpu_caps = cpufreq::read_caps(host.root());
        Ok(Self {
            config_path,
            state_path,
            cfg,
            cpu,
            cpu_caps,
            state: st,
            stock_governor: saved.stock_governor,
            stock_power_mode: saved.stock_power_mode,
            stock_energy_pref: saved.stock_energy_pref,
            stock_boost: saved.stock_boost,
            last_undervolt: saved.last_undervolt,
            backend,
            host,
            dry_run,
            family: None,
            family_stale: true,
            power_access: None,
            locks: BTreeMap::new(),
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
            gpu_usage_history: History::new(GPU_HISTORY),
            gpu_clock: None,
            battery_w_history: History::new(BATTERY_HISTORY),
            last_power_sample: None,
            history_until: None,
            last_tray_key: None,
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
        self.cpu_caps = cpufreq::read_caps(self.host.root());
        self.on_ac = on_ac;
        self.low_battery = self.is_low_battery(battery);
        self.resume.observe(suspended);
        // What the machine had before tdpd's first write, for the GUI's stock values.
        let root = self.host.root();
        let before = (
            self.stock_governor.clone(),
            self.stock_power_mode.clone(),
            self.stock_energy_pref.clone(),
            self.stock_boost,
        );
        if self.stock_governor.is_none() {
            self.stock_governor = cpufreq::current_governor(root);
        }
        if self.stock_power_mode.is_none() {
            self.stock_power_mode = cpufreq::current_power_mode(root);
        }
        if self.stock_energy_pref.is_none() {
            self.stock_energy_pref = cpufreq::current_energy_pref(root);
        }
        if self.stock_boost.is_none() {
            self.stock_boost = cpufreq::current_boost(root);
        }
        let after = (
            self.stock_governor.clone(),
            self.stock_power_mode.clone(),
            self.stock_energy_pref.clone(),
            self.stock_boost,
        );
        if after != before {
            self.save_state();
        }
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
        } else if let Some(r) = &pending {
            if followup_due {
                self.resume_followup_at = None;
            }
            r
        } else if followup_due && self.pending_apply.is_none() {
            // A deferred request applies the whole profile on a later tick;
            // the follow-up would renew only the limits and drop it.
            self.resume_followup_at = None;
            "resume follow-up"
        } else if retry_due {
            "retry"
        } else if due {
            "periodic"
        } else {
            return;
        };
        self.apply(reason, now);
    }

    /// Keeps sensor and power sampling active until `now + HISTORY_LEASE`.
    pub fn activate_history(&mut self, now: Instant) {
        self.history_until = Some(now + HISTORY_LEASE);
    }

    /// Whether a history consumer recently requested samples.
    pub fn sampling_active(&self, now: Instant) -> bool {
        self.history_until.is_some_and(|until| now < until)
    }

    /// Whether auto mode needs battery charge readings on battery.
    pub fn has_low_battery_rule(&self) -> bool {
        self.cfg.daemon.low_battery_percent.is_some()
    }

    /// Records readings for the GUI's graphs while the history lease is active.
    /// `temp_c` comes from k10temp; without it the temperature is taken from
    /// ryzenadj's info table along with power usage.
    pub fn sample(&mut self, now: Instant, s: Sample) {
        if !self.sampling_active(now) {
            return;
        }
        if let Some(t) = s.temp_c {
            self.temp_history.push(now, t);
        }
        if let Some(c) = s.clock_ghz {
            self.clock_history.push(now, c);
        }
        if let Some(u) = s.usage_pct {
            self.usage_history.push(now, u);
        }
        if let Some(g) = s.gpu_usage_pct {
            self.gpu_usage_history.push(now, g);
        }
        if let Some(gc) = s.gpu_clock_ghz {
            self.gpu_clock = Some((now, gc));
        }
        if let Some(bw) = s.battery_w {
            self.battery_w_history.push(now, bw);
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
        if s.temp_c.is_none() {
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
            Request::History => {
                self.activate_history(now);
                let gpu_clock_ghz = self
                    .gpu_clock
                    .filter(|(at, _)| now.saturating_duration_since(*at) <= sensors::MAX_AGE)
                    .map(|(_, c)| c);
                Response::History {
                    temp: self.temp_history.points(now),
                    power: self.power_history.points(now),
                    clock: self.clock_history.points(now),
                    usage: self.usage_history.points(now),
                    gpu_usage: self.gpu_usage_history.points(now),
                    gpu_clock_ghz,
                    battery_w: self.battery_w_history.points(now),
                }
            }
            Request::Subscribe => self.snapshot(now),
            Request::Reload => match load_config(&self.config_path, &self.cpu) {
                Ok(cfg) => {
                    self.cfg = cfg;
                    self.cpu_caps = cpufreq::read_caps(self.host.root());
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
            stock_power_mode: self.stock_power_mode.clone(),
            stock_energy_pref: self.stock_energy_pref.clone(),
            stock_boost: self.stock_boost,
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
        let profile = self.cfg.profiles[&name].clone();

        let timed = LIMITS_ONLY.contains(&reason);
        let limits_ok = self.last_apply.as_ref().is_some_and(|a| a.error.is_none());
        let access = match self.power_access {
            // The check may run grubby. While the limits apply without
            // access, timed reapplies can do without a new answer.
            Some(PowerAccess::NotSetUp) if timed && limits_ok => PowerAccess::NotSetUp,
            _ => self.host.power_access(),
        };
        if self.power_access != Some(access) {
            match access {
                PowerAccess::Available => log::info!("power limits available"),
                other => log::info!("power limits unavailable: {}", access_cause(other)),
            }
            self.power_access = Some(access);
        }

        // Step 1: the power limits. ryzenadj sets them through PCI config
        // space, so only Secure Boot's lockdown stops it; /dev/mem access is
        // needed for the power table alone. Under Secure Boot this is skipped.
        let mut hung = false;
        let mut limits_err = None;
        let mut extra_error = None;
        if access != PowerAccess::SecureBoot {
            let args = build_args(&profile, self.cfg.advanced.allow_soc_limits);
            let result = self.backend.apply(&args);
            hung = matches!(result, Err(BackendError::Timeout(_)));
            match &result {
                // Periodic applies succeed every minute; keep them out of the journal.
                Ok(()) if reason == "periodic" => log::debug!("applied '{name}' ({reason})"),
                Ok(()) => log::info!("applied '{name}' ({reason})"),
                // Without access a failure is expected: log it once per change.
                Err(e) if access != PowerAccess::Available => {
                    let message = e.to_string();
                    let previous = self.last_apply.as_ref().and_then(|a| a.error.as_ref());
                    if previous != Some(&message) {
                        log::error!("applying '{name}' ({reason}) failed: {message}");
                    }
                }
                Err(e) => log::error!("applying '{name}' ({reason}) failed: {e}"),
            }
            match result {
                Ok(()) if self.family_stale => hung = self.read_family(),
                Ok(()) => {}
                Err(e) => {
                    self.family_stale = true;
                    limits_err = Some(e);
                }
            }
            // Step 2: graphics clock, undervolt, skin temperature, APU power.
            // Not after a hang: that would block the loop for a second timeout.
            if !hung {
                let (err, timed_out) = self.apply_extras(&profile, &name);
                extra_error = err;
                hung = timed_out;
            }
        }
        self.backend_hung = hung;
        let previous_ok = self.last_apply.as_ref().is_none_or(|a| a.error.is_none());
        // Without access a retry would fail the same way.
        let retry = limits_err.is_some() && previous_ok && access == PowerAccess::Available;
        self.retry_at = retry.then(|| now + RETRY_AFTER_FAILURE);

        // Step 3: CPU settings, except those another power tool manages.
        // Firmware resets the power limits, not these, so the timed reapplies
        // leave them alone: a hotkey's power mode sticks until the next
        // profile, charger, sleep or reload event.
        let (cpu_errors, skipped) = if timed {
            self.last_apply
                .as_ref()
                .map(|a| (a.cpu_errors.clone(), a.skipped.clone()))
                .unwrap_or_default()
        } else {
            self.apply_cpu(&profile)
        };

        self.last_apply = Some(ApplyRecord {
            profile: name,
            reason: reason.to_string(),
            at_unix: tdp_core::now_unix(),
            error: limits_err.map(|e| e.to_string()),
            extra_error,
            cpu_errors,
            skipped,
        });
        self.last_apply_at = Some(now);
        // Live values read before this apply are out of date.
        self.info_cache = None;
        self.pending_apply = None;
    }

    /// Reads the chip family until it is known; it is read again after a
    /// limits call fails. Returns whether ryzenadj timed out.
    fn read_family(&mut self) -> bool {
        let (family, timed_out) = match self.backend.info() {
            Ok(i) => (i.family, false),
            // Printed even when the power table can't be read.
            Err(BackendError::InfoUnavailable { family, .. }) => (family, false),
            Err(e) => (None, matches!(e, BackendError::Timeout(_))),
        };
        self.family = family;
        self.family_stale = self.family.is_none();
        timed_out
    }

    /// The second ryzenadj call. Returns its error and whether it timed out.
    fn apply_extras(&mut self, profile: &Profile, name: &str) -> (Option<String>, bool) {
        let Some(family) = self.family.clone() else {
            return (None, false);
        };
        let mut args = extra_args(
            profile,
            &family,
            self.cfg.advanced.allow_undervolt,
            self.host.dgpu(),
        );
        let sending = args.iter().any(|a| a.starts_with("--set-coall="));
        // Put the Curve Optimizer back to stock once after it is switched off.
        // Families without it would reject the whole call, so they never get it.
        let reset = !sending
            && supports(&family, Feature::Undervolt)
            && !matches!(self.last_undervolt, None | Some(0));
        if reset {
            args.push(undervolt_reset_arg());
        }
        if args.is_empty() {
            return (None, false);
        }
        let result = self.backend.apply(&args);
        let timed_out = matches!(result, Err(BackendError::Timeout(_)));
        match result {
            Ok(()) => {
                let sent = if sending { profile.undervolt } else { Some(0) };
                if (sending || reset) && sent != self.last_undervolt {
                    self.last_undervolt = sent;
                    self.save_state();
                }
                (None, false)
            }
            Err(e) => {
                let message = e.to_string();
                let previous = self
                    .last_apply
                    .as_ref()
                    .and_then(|a| a.extra_error.as_ref());
                if previous != Some(&message) {
                    log::error!("applying extra settings for '{name}' failed: {message}");
                }
                (Some(message), timed_out)
            }
        }
    }

    /// Writes the profile's CPU settings. Returns write errors and skipped lines.
    fn apply_cpu(&mut self, profile: &Profile) -> (Vec<String>, Vec<String>) {
        let unit_names: Vec<&str> = locks::UNITS.iter().map(|(u, _)| *u).collect();
        let active = self.host.active_units(&unit_names);
        let tlp = if active.iter().any(|u| u == "tlp.service") {
            locks::tlp_settings(&locks::tlp_files(self.host.root()))
        } else {
            None
        };
        self.locks = locks::locks(&active, tlp.as_ref());
        let locked: BTreeSet<Setting> = self.locks.keys().copied().collect();
        let profile = self.with_stock(profile);
        let done = cpufreq::apply(self.host.root(), &profile, &locked, self.dry_run);
        for e in &done.errors {
            log::warn!("CPU setting failed: {e}");
        }
        (done.errors, done.skipped)
    }

    /// The profile with stock values for the CPU settings it leaves out but
    /// another profile sets, so that profile's values don't stick. Settings no
    /// profile uses stay `None`: tdpd never touches those.
    fn with_stock(&self, profile: &Profile) -> Profile {
        let used = |f: fn(&Profile) -> bool| self.cfg.profiles.values().any(f);
        let mut p = profile.clone();
        if p.governor.is_none() && used(|p| p.governor.is_some()) {
            p.governor.clone_from(&self.stock_governor);
        }
        if p.power_mode.is_none() && used(|p| p.power_mode.is_some()) {
            p.power_mode.clone_from(&self.stock_power_mode);
        }
        // The performance governor ignores it; filling it in would report a skip.
        if p.energy_pref.is_none()
            && p.governor.as_deref() != Some("performance")
            && used(|p| p.energy_pref.is_some())
        {
            p.energy_pref.clone_from(&self.stock_energy_pref);
        }
        if p.boost.is_none() && used(|p| p.boost.is_some()) {
            p.boost = self.stock_boost;
        }
        if p.max_clock_mhz.is_none() && used(|p| p.max_clock_mhz.is_some()) {
            // Clamped to each core's own maximum when written.
            p.max_clock_mhz = Some(CPU_CLOCK_MHZ.1);
        }
        p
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
            cpu_family: self.family.clone(),
            capabilities: self.capabilities(),
            stock_governor: self.stock_governor.clone(),
            stock_power_mode: self.stock_power_mode.clone(),
            stock_energy_pref: self.stock_energy_pref.clone(),
            stock_boost: self.stock_boost,
            locks: self.locks.clone(),
            power_access: self.power_access,
        }
    }

    fn capabilities(&self) -> Capabilities {
        // An unknown family supports nothing.
        let fam = self.family.as_deref().unwrap_or("");
        Capabilities {
            cpu: self.cpu_caps.clone(),
            gfx_clock: supports(fam, Feature::GfxClock),
            undervolt: self.cfg.advanced.allow_undervolt
                && supports(fam, Feature::Undervolt)
                && encode_undervolt(fam, -1).is_some(),
            skin_temp: supports(fam, Feature::SkinTemp),
            apu_power: self.host.dgpu() && supports(fam, Feature::ApuPower),
        }
    }

    fn tray_key(&self) -> TrayKey {
        TrayKey {
            mode: self.state.mode,
            active_profile: self.target().to_string(),
            on_ac: self.on_ac,
            apply_pending: self.pending_apply.is_some(),
            last_apply_profile: self.last_apply.as_ref().map(|a| a.profile.clone()),
            last_apply_error: self.last_apply.as_ref().and_then(|a| a.error.clone()),
            last_apply_extra_error: self.last_apply.as_ref().and_then(|a| a.extra_error.clone()),
            power_access: self.power_access,
            profiles: self.profiles(),
        }
    }

    /// Full tray state snapshot, updating the baseline for [`Daemon::take_tray_update`].
    pub fn snapshot(&mut self, now: Instant) -> Response {
        let key = self.tray_key();
        self.last_tray_key = Some(key);
        Response::Snapshot {
            status: Box::new(self.status(false, now)),
            profiles: self.profiles(),
        }
    }

    /// Returns a new [`Response::Snapshot`] only when tray-visible state changed.
    pub fn take_tray_update(&mut self, now: Instant) -> Option<Response> {
        let key = self.tray_key();
        if self.last_tray_key.as_ref() == Some(&key) {
            return None;
        }
        self.last_tray_key = Some(key);
        Some(Response::Snapshot {
            status: Box::new(self.status(false, now)),
            profiles: self.profiles(),
        })
    }

    fn info(&mut self, now: Instant) -> Result<Info, String> {
        if self.power_access == Some(PowerAccess::SecureBoot) {
            return Err("power table unavailable: blocked by Secure Boot".into());
        }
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

fn access_cause(a: PowerAccess) -> &'static str {
    match a {
        PowerAccess::Available => "available",
        PowerAccess::SecureBoot => "blocked by Secure Boot",
        PowerAccess::RestartPending => "restart to enable",
        PowerAccess::NotSetUp => "not set up",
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
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use tdp_core::config::DEFAULT_CONFIG_TOML;
    use tdp_core::cpu::CpuClass;
    use tdp_core::cpufreq::Setting;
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
        /// The family a failing info still reports.
        family_without_table: Arc<Mutex<Option<String>>>,
        /// Fails only the calls that have an argument containing this text.
        fail_containing: Arc<Mutex<Option<String>>>,
    }

    impl Backend for Mock {
        fn apply(&mut self, args: &[String]) -> Result<(), BackendError> {
            self.calls.lock().unwrap().push(args.to_vec());
            if self.hang.load(Ordering::SeqCst) {
                return Err(BackendError::Timeout(Duration::from_secs(10)));
            }
            let only = self.fail_containing.lock().unwrap().clone();
            let hit = only.is_some_and(|t| args.iter().any(|a| a.contains(&t)));
            if hit || self.fail.load(Ordering::SeqCst) {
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
                None => Err(BackendError::InfoUnavailable {
                    message: "mock".into(),
                    family: self.family_without_table.lock().unwrap().clone(),
                }),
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

        /// Every call's full argument list, oldest first.
        fn take_all(&self) -> Vec<Vec<String>> {
            std::mem::take(&mut *self.calls.lock().unwrap())
        }

        fn set_phoenix(&self) {
            *self.info_text.lock().unwrap() = Some("CPU Family: Phoenix\n".into());
        }
    }

    /// A machine with a temp sysfs root, settable running services and access.
    #[derive(Clone)]
    struct FakeHost {
        root: PathBuf,
        units: Arc<Mutex<Vec<String>>>,
        access: Arc<Mutex<PowerAccess>>,
        dgpu: bool,
    }

    impl Host for FakeHost {
        fn root(&self) -> &Path {
            &self.root
        }
        fn active_units(&mut self, _units: &[&str]) -> Vec<String> {
            self.units.lock().unwrap().clone()
        }
        fn power_access(&mut self) -> PowerAccess {
            *self.access.lock().unwrap()
        }
        fn dgpu(&self) -> bool {
            self.dgpu
        }
    }

    struct Env {
        dir: PathBuf,
        mock: Mock,
        host: FakeHost,
    }

    /// Two policies, a platform profile and global boost, like an amd-pstate laptop.
    fn write_fake_sysfs(root: &Path) {
        let mut owned: Vec<(String, &str)> = [
            ("sys/firmware/acpi/platform_profile", "balanced\n"),
            (
                "sys/firmware/acpi/platform_profile_choices",
                "low-power balanced performance\n",
            ),
            ("sys/devices/system/cpu/cpufreq/boost", "1\n"),
        ]
        .map(|(rel, c)| (rel.to_string(), c))
        .to_vec();
        let per_policy = [
            ("scaling_driver", "amd-pstate-epp\n"),
            ("scaling_governor", "powersave\n"),
            (
                "scaling_available_governors",
                "performance powersave ondemand\n",
            ),
            ("energy_performance_preference", "balance_performance\n"),
            (
                "energy_performance_available_preferences",
                "performance balance_performance power\n",
            ),
            ("cpuinfo_min_freq", "400000\n"),
            ("cpuinfo_max_freq", "4000000\n"),
            ("scaling_max_freq", "4000000\n"),
        ];
        for n in 0..2 {
            for (f, c) in per_policy {
                owned.push((format!("sys/devices/system/cpu/cpufreq/policy{n}/{f}"), c));
            }
        }
        for (rel, c) in owned {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, c).unwrap();
        }
    }

    impl Env {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("tdpd-test-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("config.toml"), DEFAULT_CONFIG_TOML).unwrap();
            let root = dir.join("root");
            write_fake_sysfs(&root);
            let host = FakeHost {
                root,
                units: Arc::default(),
                access: Arc::new(Mutex::new(PowerAccess::Available)),
                dgpu: false,
            };
            Self {
                dir,
                mock: Mock::default(),
                host,
            }
        }

        fn sys(&self, rel: &str) -> String {
            std::fs::read_to_string(self.host.root.join(rel))
                .unwrap()
                .trim()
                .to_string()
        }

        /// Every file under the fake root, for "nothing was written" checks.
        fn sys_snapshot(&self) -> Vec<(PathBuf, String)> {
            fn walk(dir: &Path, out: &mut Vec<(PathBuf, String)>) {
                for e in std::fs::read_dir(dir).unwrap().flatten() {
                    let p = e.path();
                    if p.is_dir() {
                        walk(&p, out);
                    } else {
                        out.push((p.clone(), std::fs::read_to_string(&p).unwrap()));
                    }
                }
            }
            let mut out = Vec::new();
            walk(&self.host.root, &mut out);
            out.sort();
            out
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
                Box::new(self.host.clone()),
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
        env.mock.info_calls.store(0, Ordering::SeqCst);
        *env.mock.info_text.lock().unwrap() =
            Some("| SOCKET POWER | 4.5 | |\n| THM VALUE CORE | 61.0 | |\n".into());
        let calls = || env.mock.info_calls.load(Ordering::SeqCst);
        let at = |secs| t0 + Duration::from_secs(secs);

        d.activate_history(t0);
        d.sample(
            t0,
            Sample {
                temp_c: Some(50.0),
                clock_ghz: Some(2.1),
                usage_pct: Some(34.0),
                gpu_usage_pct: Some(74.0),
                gpu_clock_ghz: Some(1.5),
                battery_w: Some(18.4),
            },
        );
        assert_eq!(calls(), 1, "first sample reads power");
        d.sample(
            at(2),
            Sample {
                temp_c: Some(51.0),
                ..Sample::default()
            },
        );
        assert_eq!(calls(), 1, "power is read every 5 s");
        // Without k10temp the temperature comes from the info table.
        d.sample(
            at(6),
            Sample {
                clock_ghz: Some(3.0),
                usage_pct: Some(80.0),
                gpu_usage_pct: Some(50.0),
                battery_w: Some(21.0),
                ..Sample::default()
            },
        );
        assert_eq!(calls(), 2);

        let Response::History {
            temp,
            power,
            clock,
            usage,
            gpu_usage,
            gpu_clock_ghz,
            battery_w,
        } = d.handle(Request::History, at(6))
        else {
            panic!("expected history");
        };
        let values = |v: &[(f32, f32)]| v.iter().map(|p| p.1).collect::<Vec<_>>();
        assert_eq!(values(&temp), [50.0, 51.0, 61.0]);
        assert_eq!(values(&power), [4.5, 4.5]);
        assert_eq!(values(&clock), [2.1, 3.0], "missing readings push nothing");
        assert_eq!(values(&usage), [34.0, 80.0]);
        assert_eq!(values(&gpu_usage), [74.0, 50.0]);
        assert_eq!(gpu_clock_ghz, Some(1.5));
        assert_eq!(values(&battery_w), [18.4, 21.0]);
        assert!(
            (temp[0].0 - 6.0).abs() < 0.01,
            "ages are relative to the request"
        );

        let Response::History { gpu_clock_ghz, .. } = d.handle(Request::History, at(20)) else {
            panic!("expected history");
        };
        assert_eq!(gpu_clock_ghz, None, "stale GPU clock is omitted");
    }

    #[test]
    fn info_is_opt_in_and_cached() {
        let env = Env::new("info");
        let mut d = env.daemon().unwrap();
        let t0 = Instant::now();
        d.start(t0, Some(true), None, S0);
        env.mock.info_calls.store(0, Ordering::SeqCst);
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
        assert_eq!(calls(), 3, "the apply reads the still unknown family");
        d.handle(Request::Status { info: true }, t);
        assert_eq!(calls(), 4, "an apply invalidates the cache");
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
        env.mock.info_calls.store(0, Ordering::SeqCst);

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
            Box::new(env.host.clone()),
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

    const AT: fn(&Instant, u64) -> Instant = |t0, s| *t0 + Duration::from_secs(s);

    fn is_coall(a: &str) -> bool {
        a.starts_with("--set-coall=")
    }

    #[test]
    fn old_config_applies_nothing_new() {
        let env = Env::new("old-config");
        env.mock.set_phoenix();
        let before = env.sys_snapshot();
        let mut d = env.daemon().unwrap();
        let t0 = Instant::now();
        d.start(t0, Some(true), None, S0);
        d.tick(AT(&t0, 60), Some(true), None, S0);
        d.handle(Request::Reapply, AT(&t0, 70));
        assert_eq!(env.mock.take_all().len(), 3, "one call per apply");
        assert_eq!(env.sys_snapshot(), before);
    }

    #[test]
    fn extra_flags_go_in_second_call() {
        let env = Env::new("extra");
        env.mock.set_phoenix();
        let mut d = env.daemon().unwrap();
        d.cfg.advanced.allow_undervolt = true;
        let turbo = d.cfg.profiles.get_mut("turbo").unwrap();
        turbo.undervolt = Some(-10);
        turbo.gfx_min_mhz = Some(400);
        turbo.gfx_max_mhz = Some(800);
        let t0 = Instant::now();
        d.start(t0, Some(true), None, S0);
        env.mock.take_all();
        let set = Request::Set {
            profile: "turbo".into(),
        };
        d.handle(set, AT(&t0, 2));
        let calls = env.mock.take_all();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0][0], TURBO);
        assert!(!calls[0].iter().any(|a| is_coall(a)), "{:?}", calls[0]);
        assert!(calls[1].iter().any(|a| is_coall(a)), "{:?}", calls[1]);
        assert!(calls[1].contains(&"--set-coall=1048566".to_string()));
        assert!(!calls[1].iter().any(|a| a.contains("gfxclk")), "Phoenix");
    }

    #[test]
    fn extra_flags_failure_keeps_limits_ok() {
        let env = Env::new("extra-fail");
        env.mock.set_phoenix();
        *env.mock.fail_containing.lock().unwrap() = Some("--set-coall".into());
        let mut d = env.daemon().unwrap();
        d.cfg.advanced.allow_undervolt = true;
        d.cfg.profiles.get_mut("balanced").unwrap().undervolt = Some(-10);
        d.start(Instant::now(), Some(true), None, S0);
        let a = d.last_apply.clone().unwrap();
        assert_eq!(a.error, None);
        assert!(a.extra_error.unwrap().contains("boom"));
        assert_eq!(d.retry_at, None);
        assert_eq!(d.last_undervolt, None, "failed call is not remembered");
    }

    #[test]
    fn undervolt_reset_once_when_disabled() {
        let env = Env::new("uv-reset");
        env.mock.set_phoenix();
        let mut d = env.daemon().unwrap();
        d.cfg.advanced.allow_undervolt = true;
        d.cfg.profiles.get_mut("balanced").unwrap().undervolt = Some(-10);
        let t0 = Instant::now();
        d.start(t0, Some(true), None, S0);
        assert_eq!(env.mock.take_all().len(), 2);
        assert_eq!(
            state::load(&env.dir.join("state.json"))
                .unwrap()
                .last_undervolt,
            Some(-10)
        );

        d.cfg.advanced.allow_undervolt = false;
        d.tick(AT(&t0, 60), Some(true), None, S0);
        let calls = env.mock.take_all();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[1], ["--set-coall=0"]);
        assert_eq!(
            state::load(&env.dir.join("state.json"))
                .unwrap()
                .last_undervolt,
            Some(0)
        );
        d.tick(AT(&t0, 120), Some(true), None, S0);
        assert_eq!(env.mock.take_all().len(), 1, "reset is sent once");

        // A fresh install never sends it.
        let fresh = Env::new("uv-fresh");
        fresh.mock.set_phoenix();
        let mut d = fresh.daemon().unwrap();
        d.start(t0, Some(true), None, S0);
        d.tick(AT(&t0, 60), Some(true), None, S0);
        let calls = fresh.mock.take_all();
        assert_eq!(calls.len(), 2);
        assert!(!calls.iter().flatten().any(|a| is_coall(a)));
    }

    #[test]
    fn not_set_up_still_runs_ryzenadj() {
        let env = Env::new("not-set-up");
        env.mock.set_phoenix();
        *env.host.access.lock().unwrap() = PowerAccess::NotSetUp;
        let mut d = env.daemon().unwrap();
        d.cfg.profiles.get_mut("balanced").unwrap().boost = Some(false);
        d.start(Instant::now(), Some(true), None, S0);
        assert_eq!(env.mock.take(), [BALANCED]);
        assert_eq!(d.family.as_deref(), Some("Phoenix"));
        let s = status(d.handle(Request::Status { info: false }, Instant::now()));
        assert_eq!(s.last_apply.unwrap().error, None);
        assert_eq!(s.power_access, Some(PowerAccess::NotSetUp));
        assert_eq!(env.sys("sys/devices/system/cpu/cpufreq/boost"), "0");
    }

    #[test]
    fn secure_boot_makes_no_backend_calls() {
        let env = Env::new("secure-boot");
        env.mock.set_phoenix();
        *env.host.access.lock().unwrap() = PowerAccess::SecureBoot;
        let mut d = env.daemon().unwrap();
        d.cfg.profiles.get_mut("balanced").unwrap().boost = Some(false);
        let t0 = Instant::now();
        d.start(t0, Some(true), None, S0);
        d.activate_history(t0);
        d.sample(t0 + Duration::from_secs(6), Sample::default());
        assert_eq!(env.mock.take_all().len(), 0);
        assert_eq!(env.mock.info_calls.load(Ordering::SeqCst), 0);
        let s = status(d.handle(Request::Status { info: true }, t0 + Duration::from_secs(6)));
        assert_eq!(s.last_apply.unwrap().error, None);
        assert!(
            s.info_error
                .as_deref()
                .is_some_and(|e| e.contains("Secure Boot")),
            "{:?}",
            s.info_error
        );
        assert_eq!(env.sys("sys/devices/system/cpu/cpufreq/boost"), "0");
    }

    #[test]
    fn failure_without_access_sets_no_retry() {
        let env = Env::new("fail-no-access");
        env.mock.fail.store(true, Ordering::SeqCst);
        *env.host.access.lock().unwrap() = PowerAccess::NotSetUp;
        let mut d = env.daemon().unwrap();
        let t0 = Instant::now();
        d.start(t0, Some(true), None, S0);
        assert!(d.last_apply.as_ref().unwrap().error.is_some());
        assert_eq!(d.retry_at, None);
        // With access, a failure is retried as before.
        *env.host.access.lock().unwrap() = PowerAccess::Available;
        d.last_apply = None;
        d.tick(AT(&t0, 60), Some(true), None, S0);
        assert!(d.retry_at.is_some());
    }

    #[test]
    fn family_read_again_until_known() {
        let env = Env::new("family-again");
        let mut d = env.daemon().unwrap();
        let t0 = Instant::now();
        d.start(t0, Some(true), None, S0);
        assert_eq!(d.family, None);
        env.mock.set_phoenix();
        d.tick(AT(&t0, 60), Some(true), None, S0);
        assert_eq!(d.family.as_deref(), Some("Phoenix"));
    }

    #[test]
    fn extras_apply_without_a_power_table() {
        let env = Env::new("family-no-table");
        *env.mock.family_without_table.lock().unwrap() = Some("Phoenix".into());
        let mut d = env.daemon().unwrap();
        d.cfg.profiles.get_mut("balanced").unwrap().skin_temp_c = Some(45);
        d.start(Instant::now(), Some(true), None, S0);
        let calls = env.mock.take_all();
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert_eq!(calls[1], ["--apu-skin-temp=45"]);
    }

    #[test]
    fn timed_reapply_skips_the_access_check_while_limits_work() {
        let env = Env::new("access-cached");
        *env.host.access.lock().unwrap() = PowerAccess::NotSetUp;
        let mut d = env.daemon().unwrap();
        let t0 = Instant::now();
        d.start(t0, Some(true), None, S0);
        *env.host.access.lock().unwrap() = PowerAccess::Available;
        d.tick(AT(&t0, 60), Some(true), None, S0);
        assert_eq!(d.last_apply.as_ref().unwrap().reason, "periodic");
        assert_eq!(d.power_access, Some(PowerAccess::NotSetUp));
        d.handle(Request::Reapply, AT(&t0, 70));
        assert_eq!(d.power_access, Some(PowerAccess::Available));
    }

    #[test]
    fn unset_cpu_settings_return_to_stock() {
        let env = Env::new("back-to-stock");
        let cpufreq = "sys/devices/system/cpu/cpufreq";
        let read = || {
            [
                "policy1/scaling_governor",
                "policy1/energy_performance_preference",
                "boost",
                "policy1/scaling_max_freq",
            ]
            .map(|f| env.sys(&format!("{cpufreq}/{f}")))
        };
        let stock = read();
        let mut d = env.daemon().unwrap();
        let p = d.cfg.profiles.get_mut("silent").unwrap();
        p.governor = Some("ondemand".into());
        p.energy_pref = Some("power".into());
        p.boost = Some(false);
        p.max_clock_mhz = Some(1400);
        p.power_mode = Some("low-power".into());
        let t0 = Instant::now();
        d.start(t0, Some(false), None, S0);
        assert_eq!(read(), ["ondemand", "power", "0", "1400000"]);
        // On AC, balanced sets none of them.
        d.tick(AT(&t0, 20), Some(true), None, S0);
        assert_eq!(read(), stock);
        assert_eq!(env.sys("sys/firmware/acpi/platform_profile"), "balanced");
    }

    #[test]
    fn followup_does_not_drop_a_deferred_switch() {
        let env = Env::new("followup-pending");
        let mut d = env.daemon().unwrap();
        d.cfg.profiles.get_mut("turbo").unwrap().governor = Some("performance".into());
        let t0 = Instant::now();
        let slept = Duration::from_secs(60);
        let set = |p: &str| Request::Set { profile: p.into() };
        d.start(t0, Some(true), None, S0);
        d.tick(AT(&t0, 20), Some(true), None, slept);
        // The second switch is too soon after the first, and still is when
        // the follow-up comes due at 30 s.
        d.handle(set("silent"), AT(&t0, 29));
        d.handle(set("turbo"), AT(&t0, 30));
        d.tick(AT(&t0, 30), Some(true), None, slept);
        assert!(d.pending_apply.is_some());
        d.tick(AT(&t0, 32), Some(true), None, slept);
        assert_eq!(d.last_apply.as_ref().unwrap().reason, "manual");
        assert_eq!(
            env.sys("sys/devices/system/cpu/cpufreq/policy0/scaling_governor"),
            "performance"
        );
        assert_eq!(d.resume_followup_at, None);
    }

    #[test]
    fn access_change_logged_once_and_resumes() {
        let env = Env::new("access-change");
        *env.host.access.lock().unwrap() = PowerAccess::SecureBoot;
        let mut d = env.daemon().unwrap();
        let t0 = Instant::now();
        d.start(t0, Some(true), None, S0);
        d.tick(AT(&t0, 60), Some(true), None, S0);
        assert_eq!(env.mock.take_all().len(), 0);

        *env.host.access.lock().unwrap() = PowerAccess::Available;
        d.tick(AT(&t0, 120), Some(true), None, S0);
        assert_eq!(env.mock.take(), [BALANCED]);
        let s = status(d.handle(Request::Status { info: false }, AT(&t0, 121)));
        assert_eq!(s.power_access, Some(PowerAccess::Available));
    }

    #[test]
    fn locked_setting_never_written() {
        let env = Env::new("locked");
        *env.host.units.lock().unwrap() = vec!["tlp.service".into()];
        let etc = env.host.root.join("etc");
        std::fs::create_dir_all(&etc).unwrap();
        std::fs::write(
            etc.join("tlp.conf"),
            "CPU_SCALING_GOVERNOR_ON_AC=powersave\n",
        )
        .unwrap();
        let mut d = env.daemon().unwrap();
        let p = d.cfg.profiles.get_mut("balanced").unwrap();
        p.governor = Some("performance".into());
        p.boost = Some(false);
        d.start(Instant::now(), Some(true), None, S0);
        assert_eq!(
            env.sys("sys/devices/system/cpu/cpufreq/policy0/scaling_governor"),
            "powersave"
        );
        assert_eq!(env.sys("sys/devices/system/cpu/cpufreq/boost"), "0");
        let s = status(d.handle(Request::Status { info: false }, Instant::now()));
        assert_eq!(
            s.locks.get(&Setting::Governor).map(String::as_str),
            Some("TLP")
        );
        assert_eq!(s.locks.len(), 1);
    }

    #[test]
    fn stock_cpu_values_saved_before_first_write() {
        let env = Env::new("stock-cpu");
        let mode = "sys/firmware/acpi/platform_profile";
        let epp = "sys/devices/system/cpu/cpufreq/policy0/energy_performance_preference";
        let boost = "sys/devices/system/cpu/cpufreq/boost";
        std::fs::write(env.host.root.join(mode), "low-power\n").unwrap();
        std::fs::write(env.host.root.join(epp), "power\n").unwrap();
        std::fs::write(env.host.root.join(boost), "0\n").unwrap();
        let mut d = env.daemon().unwrap();
        let p = d.cfg.profiles.get_mut("balanced").unwrap();
        p.power_mode = Some("performance".into());
        p.energy_pref = Some("performance".into());
        p.boost = Some(true);
        let t0 = Instant::now();
        d.start(t0, Some(true), None, S0);
        assert_eq!(env.sys(mode), "performance");
        assert_eq!(env.sys(boost), "1");
        let s = status(d.handle(Request::Status { info: false }, t0));
        assert_eq!(s.stock_power_mode.as_deref(), Some("low-power"));
        assert_eq!(s.stock_energy_pref.as_deref(), Some("power"));
        assert_eq!(s.stock_boost, Some(false));

        let mut d = env.daemon().unwrap();
        d.start(t0, Some(true), None, S0);
        let s = status(d.handle(Request::Status { info: false }, t0));
        assert_eq!(
            (s.stock_power_mode.as_deref(), s.stock_boost),
            (Some("low-power"), Some(false)),
            "kept across restarts"
        );
    }

    #[test]
    fn timed_reapply_leaves_cpu_settings_alone() {
        let env = Env::new("timed-cpu");
        let gov = "sys/devices/system/cpu/cpufreq/policy0/scaling_governor";
        let mut d = env.daemon().unwrap();
        d.cfg.profiles.get_mut("balanced").unwrap().governor = Some("performance".into());
        let t0 = Instant::now();
        d.start(t0, Some(true), None, S0);
        assert_eq!(env.sys(gov), "performance");
        // A hotkey or the user changes it; timed reapplies keep their hands off.
        std::fs::write(env.host.root.join(gov), "powersave\n").unwrap();
        d.tick(AT(&t0, 70), Some(true), None, S0);
        assert_eq!(d.last_apply.as_ref().unwrap().reason, "periodic");
        assert_eq!(env.sys(gov), "powersave");
        // An asked-for reapply applies the whole profile again.
        d.handle(Request::Reapply, AT(&t0, 90));
        assert_eq!(d.last_apply.as_ref().unwrap().reason, "requested");
        assert_eq!(env.sys(gov), "performance");
    }

    #[test]
    fn stock_governor_saved_before_first_write() {
        let env = Env::new("stock-gov");
        let gov = "sys/devices/system/cpu/cpufreq/policy0/scaling_governor";
        std::fs::write(env.host.root.join(gov), "ondemand\n").unwrap();
        let mut d = env.daemon().unwrap();
        d.cfg.profiles.get_mut("balanced").unwrap().governor = Some("performance".into());
        let t0 = Instant::now();
        d.start(t0, Some(true), None, S0);
        assert_eq!(env.sys(gov), "performance");
        let s = status(d.handle(Request::Status { info: false }, t0));
        assert_eq!(s.stock_governor.as_deref(), Some("ondemand"));

        let mut d = env.daemon().unwrap();
        d.start(t0, Some(true), None, S0);
        let s = status(d.handle(Request::Status { info: false }, t0));
        assert_eq!(
            s.stock_governor.as_deref(),
            Some("ondemand"),
            "kept across restarts"
        );
    }

    #[test]
    fn deferred_profile_switch_runs_cpu_settings_even_when_followup_is_due() {
        let env = Env::new("pending-over-followup");
        let gov = "sys/devices/system/cpu/cpufreq/policy0/scaling_governor";
        let mut d = env.daemon().unwrap();
        d.cfg.profiles.get_mut("turbo").unwrap().governor = Some("performance".into());
        let t0 = Instant::now();
        d.start(t0, Some(true), None, S0);

        // Resume schedules a follow-up 10 s later (at t0 + 12 s).
        d.tick(
            t0 + Duration::from_secs(2),
            Some(true),
            None,
            Duration::from_secs(60),
        );
        env.mock.take();

        // A profile switch 1 s later is deferred; when the tick at t0 + 12 s
        // fires both pending_apply and resume_followup_at, the switch must win
        // so CPU settings are applied and the follow-up is cleared.
        d.handle(
            Request::Set {
                profile: "turbo".into(),
            },
            t0 + Duration::from_secs(3),
        );
        d.tick(
            t0 + Duration::from_secs(12),
            Some(true),
            None,
            Duration::from_secs(60),
        );
        assert_eq!(env.mock.take(), [TURBO]);
        assert_eq!(d.last_apply.as_ref().unwrap().reason, "manual");
        assert_eq!(env.sys(gov), "performance");
        assert_eq!(d.resume_followup_at, None);
    }

    #[test]
    fn idle_daemon_skips_sampling_and_expires_history_lease() {
        let env = Env::new("idle-lease");
        let mut d = env.daemon().unwrap();
        let t0 = Instant::now();
        d.start(t0, Some(true), None, S0);
        env.mock.info_calls.store(0, Ordering::SeqCst);
        *env.mock.info_text.lock().unwrap() =
            Some("| SOCKET POWER | 4.5 | |\n| THM VALUE CORE | 61.0 | |\n".into());
        let calls = || env.mock.info_calls.load(Ordering::SeqCst);
        let at = |secs| t0 + Duration::from_secs(secs);

        assert!(!d.sampling_active(t0));
        d.sample(
            t0,
            Sample {
                temp_c: Some(50.0),
                ..Sample::default()
            },
        );
        assert_eq!(calls(), 0, "idle daemon must not run ryzenadj --info");

        d.handle(Request::History, at(1));
        assert!(d.sampling_active(at(1)));
        assert!(d.sampling_active(at(15)));
        assert!(!d.sampling_active(at(16)));

        d.sample(
            at(2),
            Sample {
                temp_c: Some(51.0),
                ..Sample::default()
            },
        );
        assert_eq!(calls(), 1);

        d.sample(
            at(16),
            Sample {
                temp_c: Some(52.0),
                ..Sample::default()
            },
        );
        assert_eq!(calls(), 1, "expired lease skips sampling");
    }

    #[test]
    fn tray_updates_skip_unchanged_periodic_reapply() {
        let env = Env::new("tray-updates");
        let mut d = env.daemon().unwrap();
        let t0 = Instant::now();
        let at = |secs| t0 + Duration::from_secs(secs);
        d.start(t0, Some(true), None, S0);

        assert!(matches!(
            d.snapshot(t0),
            Response::Snapshot { ref profiles, .. } if profiles.len() == 5
        ));
        assert_eq!(d.take_tray_update(t0), None);

        // Silent 60 s periodic reapply keeps the same tray state.
        d.tick(at(60), Some(true), None, S0);
        assert_eq!(d.last_apply.as_ref().unwrap().reason, "periodic");
        assert_eq!(d.take_tray_update(at(60)), None);

        // AC unplug changes active profile and on_ac.
        d.tick(at(62), Some(false), None, S0);
        assert!(matches!(
            d.take_tray_update(at(62)),
            Some(Response::Snapshot { status, .. })
                if status.active_profile == "silent" && status.on_ac == Some(false)
        ));
        assert_eq!(d.take_tray_update(at(62)), None);

        // Manual Set updates mode and active profile.
        d.handle(
            Request::Set {
                profile: "turbo".into(),
            },
            at(65),
        );
        assert!(matches!(
            d.take_tray_update(at(65)),
            Some(Response::Snapshot { status, .. })
                if status.mode == Mode::Manual && status.active_profile == "turbo"
        ));

        // Failure on retry updates last_apply.error, then recovery clears it.
        env.mock.fail.store(true, Ordering::SeqCst);
        d.tick(at(125), Some(false), None, S0);
        assert!(matches!(
            d.take_tray_update(at(125)),
            Some(Response::Snapshot { status, .. })
                if status.last_apply.as_ref().and_then(|a| a.error.as_ref()).is_some()
        ));
    }

    #[test]
    fn cpu_caps_cached_until_reload() {
        let env = Env::new("caps-cache");
        let p0 = env.host.root.join("sys/devices/system/cpu/cpufreq/policy0");
        std::fs::write(p0.join("scaling_driver"), "amd-pstate-epp\n").unwrap();
        let mut d = env.daemon().unwrap();
        let t0 = Instant::now();
        d.start(t0, Some(true), None, S0);

        let s = status(d.handle(Request::Status { info: false }, t0));
        assert_eq!(s.capabilities.cpu.driver.as_deref(), Some("amd-pstate-epp"));

        std::fs::write(p0.join("scaling_driver"), "acpi-cpufreq\n").unwrap();
        let cached = status(d.handle(Request::Status { info: false }, t0));
        assert_eq!(
            cached.capabilities.cpu.driver.as_deref(),
            Some("amd-pstate-epp"),
            "Status uses cached CpuCaps"
        );

        let reloaded = status(d.handle(Request::Reload, t0 + Duration::from_secs(3)));
        assert_eq!(
            reloaded.capabilities.cpu.driver.as_deref(),
            Some("acpi-cpufreq")
        );
    }
}
