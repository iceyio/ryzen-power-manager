//! Core library for ryzen-power-manager.
//!
//! Everything here except [`backend::Ryzenadj`], [`cpu::detect`],
//! [`cpu::amd_gpu_count`], [`access::detect`],
//! [`cpufreq::read_caps`] / [`cpufreq::apply`],
//! the readers in [`power`], [`resume::suspended_time`], the readers in
//! [`sensors`] and [`health::config_ok`] / [`health::find_in_path`] and [`write_atomic`] is free of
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
/// Where the .deb and .rpm put their own ryzenadj, apart from any distro copy.
pub const BUNDLED_RYZENADJ: &str = "/usr/libexec/ryzen-power-manager/ryzenadj";

/// The ryzenadj to run: the bundled one when installed, else `ryzenadj` on
/// `PATH`.
pub fn ryzenadj_path() -> std::path::PathBuf {
    let bundled = std::path::Path::new(BUNDLED_RYZENADJ);
    if bundled.exists() {
        bundled.into()
    } else {
        DEFAULT_RYZENADJ.into()
    }
}

/// Seconds since the Unix epoch (0 if the clock is before 1970).
pub fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Replaces `path` with `text` so readers see the old or the new file, never
/// a partial one, even after a crash.
pub fn write_atomic(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    use std::fs::{self, File, OpenOptions};
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    use std::path::Path;
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let mut tmp_name = path.as_os_str().to_owned();
    tmp_name.push(format!(
        ".tmp.{}.{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let tmp = Path::new(&tmp_name);
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o644)
        .open(tmp)?;
    let res = (|| -> std::io::Result<()> {
        // mode() respects umask; ensure 0644 explicitly.
        f.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o644))?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        drop(f);
        fs::rename(tmp, path)
    })();
    if let Err(e) = res {
        let _ = fs::remove_file(tmp);
        return Err(e);
    }
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    File::open(dir)?.sync_all()
}
