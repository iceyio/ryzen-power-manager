//! Core library for ryzen-tdp-manager.
//!
//! Everything here except [`backend::Ryzenadj`], [`cpu::detect`],
//! [`power::ac_online`] and [`resume::suspended_time`] is free of I/O, so the
//! validation and policy logic can be unit-tested.

pub mod backend;
pub mod config;
pub mod cpu;
pub mod envelope;
pub mod ipc;
pub mod mode;
pub mod power;
pub mod resume;
pub mod ryzenadj;
pub mod validate;

pub const DEFAULT_CONFIG_PATH: &str = "/etc/ryzen-tdp-manager/config.toml";
pub const DEFAULT_SOCKET_PATH: &str = "/run/ryzen-tdp-manager/tdpd.sock";
pub const DEFAULT_STATE_DIR: &str = "/var/lib/ryzen-tdp-manager";
pub const DEFAULT_RYZENADJ: &str = "ryzenadj";
