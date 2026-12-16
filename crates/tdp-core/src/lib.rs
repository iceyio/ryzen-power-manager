//! Core library for ryzen-power-manager.
//!
//! Everything here except [`backend::Ryzenadj`], [`cpu::detect`],
//! [`cpu::amd_gpu_count`], [`access::detect`],
//! [`cpufreq::read_caps`] / [`cpufreq::apply`],
//! [`power::ac_online`], [`resume::suspended_time`], the readers in
//! [`sensors`] and [`health::config_ok`] / [`health::find_in_path`] is free of
//! I/O, so the validation and policy logic can be unit-tested.

pub mod access;
pub mod apply;
pub mod backend;
pub mod config;
pub mod cpu;
pub mod cpufreq;
pub mod envelope;
pub mod health;
pub mod ipc;
pub mod locks;
pub mod mode;
pub mod power;
pub mod process;
pub mod resume;
pub mod ryzenadj;
pub mod sensors;
pub mod validate;

pub const DEFAULT_CONFIG_PATH: &str = "/etc/ryzen-power-manager/config.toml";
pub const DEFAULT_SOCKET_PATH: &str = "/run/ryzen-power-manager/tdpd.sock";
pub const DEFAULT_STATE_DIR: &str = "/var/lib/ryzen-power-manager";
pub const DEFAULT_RYZENADJ: &str = "ryzenadj";

/// Seconds since the Unix epoch (0 if the clock is before 1970).
pub fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}
