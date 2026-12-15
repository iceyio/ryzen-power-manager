//! `tdpctl repair` and `tdpctl restart`: root-only service commands that
//! tdp-gui runs through pkexec.

use crate::apply::write_atomic;
use anyhow::{Context, bail};
use std::path::PathBuf;
use std::process::Command;
use tdp_core::config::{Config, DEFAULT_CONFIG_TOML};
use tdp_core::cpu::CpuClass;
use tdp_core::health::{TDP_GROUP, config_ok, cpu_supported, group_members};

pub const SERVICE: &str = "tdpd.service";

/// Runs a program. Returns whether it succeeded, plus its stdout and stderr.
pub trait Runner {
    fn run(&mut self, prog: &str, args: &[&str]) -> std::io::Result<(bool, String)>;
}

pub struct SystemRunner;

impl Runner for SystemRunner {
    fn run(&mut self, prog: &str, args: &[&str]) -> std::io::Result<(bool, String)> {
        let out = Command::new(prog).args(args).output()?;
        let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&out.stderr));
        Ok((out.status.success(), text.trim().to_owned()))
    }
}

/// The file system root, so tests can use a temp dir instead of `/`.
pub struct Paths {
    pub root: PathBuf,
}

impl Paths {
    pub fn system() -> Self {
        Self { root: "/".into() }
    }

    /// Joins an absolute path onto the root.
    pub fn at(&self, abs: &str) -> PathBuf {
        self.root.join(abs.trim_start_matches('/'))
    }
}

/// Runs a command that must succeed. `done` is what was fixed before it.
fn must(r: &mut dyn Runner, done: &[String], prog: &str, args: &[&str]) -> anyhow::Result<()> {
    let cmd = format!("{prog} {}", args.join(" "));
    let (ok, out) = r
        .run(prog, args)
        .with_context(|| format!("cannot run {cmd}"))?;
    if ok {
        return Ok(());
    }
    let so_far = if done.is_empty() {
        "nothing fixed yet".to_owned()
    } else {
        format!("fixed so far: {}", done.join("; "))
    };
    bail!("`{cmd}` failed ({so_far}): {out}")
}

pub fn restart(r: &mut dyn Runner) -> anyhow::Result<()> {
    must(r, &[], "systemctl", &["restart", SERVICE])
}

/// Maps a uid to a user name using `/etc/passwd` text.
fn caller_name(uid: &str, etc_passwd: &str) -> Option<String> {
    etc_passwd.lines().find_map(|l| {
        let mut f = l.split(':');
        let name = f.next()?;
        (f.nth(1)? == uid).then(|| name.to_owned())
    })
}

/// The user that ran pkexec or sudo, if any.
pub fn invoking_user(p: &Paths) -> Option<String> {
    let uid = std::env::var("PKEXEC_UID")
        .or_else(|_| std::env::var("SUDO_UID"))
        .ok()?;
    caller_name(&uid, &std::fs::read_to_string(p.at("/etc/passwd")).ok()?)
}

/// Fixes the config, the service and the group, in that order. Returns one
/// line per fix. Stops at the first fix that fails.
pub fn repair(
    p: &Paths,
    user: Option<&str>,
    class: CpuClass,
    r: &mut dyn Runner,
) -> anyhow::Result<Vec<String>> {
    let mut done = Vec::new();

    let cfg_path = p.at(tdp_core::DEFAULT_CONFIG_PATH);
    let mut config_fixed = false;
    if cpu_supported(class, Config::load(&cfg_path).ok().as_ref()) && !config_ok(&cfg_path, class) {
        let mut line = "wrote the default config".to_owned();
        if cfg_path.exists() {
            let mut broken = cfg_path.as_os_str().to_owned();
            broken.push(".broken");
            std::fs::rename(&cfg_path, &broken)
                .with_context(|| format!("cannot move {}", cfg_path.display()))?;
            line = "moved the broken config to config.toml.broken and wrote the defaults".into();
        }
        write_atomic(&cfg_path, DEFAULT_CONFIG_TOML)
            .with_context(|| format!("cannot write {}", cfg_path.display()))?;
        done.push(line);
        config_fixed = true;
    }

    let enabled = r.run("systemctl", &["is-enabled", "--quiet", SERVICE])?.0;
    if !enabled {
        must(r, &done, "systemctl", &["enable", SERVICE])?;
        done.push(format!("enabled {SERVICE}"));
    }
    let active = r.run("systemctl", &["is-active", "--quiet", SERVICE])?.0;
    // A fixed config only takes effect after the daemon restarts.
    if !active || config_fixed {
        must(r, &done, "systemctl", &["restart", SERVICE])?;
        done.push(format!("restarted {SERVICE}"));
    }

    match user {
        None => done.push("skipped the tdp group: run through pkexec or sudo".into()),
        Some(u) => {
            let etc_group = std::fs::read_to_string(p.at("/etc/group")).unwrap_or_default();
            if !group_members(&etc_group, TDP_GROUP).iter().any(|m| m == u) {
                must(r, &done, "usermod", &["-aG", TDP_GROUP, u])?;
                done.push(format!("added {u} to the {TDP_GROUP} group"));
            }
        }
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct FakeRunner {
        calls: Vec<String>,
        fail: Vec<&'static str>,
        inactive: bool,
        disabled: bool,
        /// Config file to read when `restart` runs, with what it held.
        watch: Option<(PathBuf, String)>,
    }

    impl Runner for FakeRunner {
        fn run(&mut self, prog: &str, args: &[&str]) -> std::io::Result<(bool, String)> {
            self.calls.push(format!("{prog} {}", args.join(" ")));
            if let (Some("restart"), Some((path, seen))) = (args.first().copied(), &mut self.watch)
            {
                *seen = std::fs::read_to_string(path).unwrap();
            }
            let ok = match args.first().copied() {
                Some("is-active") => !self.inactive,
                Some("is-enabled") => !self.disabled,
                _ => !self.fail.contains(&prog),
            };
            Ok((ok, "fake output".into()))
        }
    }

    fn root(name: &str, config: Option<&str>, group: &str) -> Paths {
        let root = std::env::temp_dir().join(format!("tdpctl-admin-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let p = Paths { root };
        std::fs::create_dir_all(p.at("/etc/ryzen-tdp-manager")).unwrap();
        if let Some(c) = config {
            std::fs::write(p.at(tdp_core::DEFAULT_CONFIG_PATH), c).unwrap();
        }
        std::fs::write(p.at("/etc/group"), group).unwrap();
        p
    }

    fn read(p: &Paths, abs: &str) -> String {
        std::fs::read_to_string(p.at(abs)).unwrap()
    }

    #[test]
    fn restart_runs_systemctl() {
        let mut r = FakeRunner::default();
        restart(&mut r).unwrap();
        assert_eq!(r.calls, ["systemctl restart tdpd.service"]);
    }

    #[test]
    fn repair_fixes_only_what_is_broken() {
        let p = root("broken-only", Some(DEFAULT_CONFIG_TOML), "tdp:x:964:\n");
        let mut r = FakeRunner {
            inactive: true,
            ..Default::default()
        };
        let lines = repair(&p, Some("isaiah"), CpuClass::U, &mut r).unwrap();
        assert!(r.calls.contains(&"systemctl restart tdpd.service".into()));
        assert!(r.calls.contains(&"usermod -aG tdp isaiah".into()));
        assert!(!r.calls.iter().any(|c| c.contains("enable tdpd")));
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert_eq!(read(&p, tdp_core::DEFAULT_CONFIG_PATH), DEFAULT_CONFIG_TOML);
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn repair_enables_a_disabled_service() {
        let p = root("disabled", Some(DEFAULT_CONFIG_TOML), "tdp:x:964:isaiah\n");
        let mut r = FakeRunner {
            disabled: true,
            ..Default::default()
        };
        let lines = repair(&p, Some("isaiah"), CpuClass::U, &mut r).unwrap();
        assert_eq!(lines, ["enabled tdpd.service"]);
        assert!(r.calls.contains(&"systemctl enable tdpd.service".into()));
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn repair_replaces_broken_config_before_restart() {
        let p = root("bad-config", Some("not toml"), "tdp:x:964:isaiah\n");
        let cfg = tdp_core::DEFAULT_CONFIG_PATH;
        let mut r = FakeRunner {
            watch: Some((p.at(cfg), String::new())),
            ..Default::default()
        };
        repair(&p, Some("isaiah"), CpuClass::U, &mut r).unwrap();
        assert_eq!(read(&p, &format!("{cfg}.broken")), "not toml");
        assert_eq!(read(&p, cfg), DEFAULT_CONFIG_TOML);
        // The restart ran after the write, so it saw the new config.
        assert_eq!(r.watch.unwrap().1, DEFAULT_CONFIG_TOML);
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn repair_leaves_config_on_unsupported_cpu() {
        let p = root("unsupported", Some("not toml"), "tdp:x:964:isaiah\n");
        let mut r = FakeRunner::default();
        let lines = repair(&p, Some("isaiah"), CpuClass::Desktop, &mut r).unwrap();
        assert!(lines.is_empty(), "{lines:?}");
        assert_eq!(read(&p, tdp_core::DEFAULT_CONFIG_PATH), "not toml");
        assert!(!p.at("/etc/ryzen-tdp-manager/config.toml.broken").exists());
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn repair_reports_failed_fix() {
        let p = root("failed", Some(DEFAULT_CONFIG_TOML), "tdp:x:964:\n");
        let mut r = FakeRunner {
            inactive: true,
            fail: vec!["usermod"],
            ..Default::default()
        };
        let err = repair(&p, Some("isaiah"), CpuClass::U, &mut r).unwrap_err();
        let text = err.to_string();
        assert!(text.contains("usermod"), "{text}");
        assert!(text.contains("restarted tdpd.service"), "{text}");
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn caller_name_from_passwd() {
        let passwd = "root:x:0:0::/root:/bin/bash\nisaiah:x:1000:1000::/home/isaiah:/bin/zsh\n";
        assert_eq!(caller_name("1000", passwd).as_deref(), Some("isaiah"));
        assert_eq!(caller_name("1001", passwd), None);
    }

    #[test]
    fn caller_name_none_skips_group() {
        let p = root("no-user", Some(DEFAULT_CONFIG_TOML), "tdp:x:964:\n");
        let mut r = FakeRunner::default();
        let lines = repair(&p, None, CpuClass::U, &mut r).unwrap();
        assert!(!r.calls.iter().any(|c| c.starts_with("usermod")));
        assert!(lines.iter().any(|l| l.contains("skipped the tdp group")));
        std::fs::remove_dir_all(&p.root).unwrap();
    }
}
