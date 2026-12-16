//! `tdpctl repair` and `tdpctl restart`: root-only service commands that
//! tdp-gui runs through pkexec, and `tdpctl uninstall`.

use crate::apply::write_atomic;
use anyhow::{Context, bail};
use std::path::{Path, PathBuf};
use std::process::Command;
use tdp_core::config::{Config, DEFAULT_CONFIG_TOML, render};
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
    let old = Config::load(&cfg_path).ok();
    if cpu_supported(class, old.as_ref()) && !config_ok(&cfg_path, class) {
        let mut line = "wrote the default config".to_owned();
        if cfg_path.exists() {
            let mut broken = cfg_path.as_os_str().to_owned();
            broken.push(".broken");
            std::fs::rename(&cfg_path, &broken)
                .with_context(|| format!("cannot move {}", cfg_path.display()))?;
            line = "moved the broken config to config.toml.broken and wrote the defaults".into();
        }
        // Keep `force` and the envelope overrides, or tdpd would refuse to start.
        let text = old.map_or_else(
            || DEFAULT_CONFIG_TOML.to_owned(),
            |old| {
                let mut cfg = Config::builtin();
                cfg.advanced = old.advanced;
                cfg.envelope = old.envelope;
                if cfg == Config::builtin() {
                    DEFAULT_CONFIG_TOML.to_owned()
                } else {
                    render(&cfg)
                }
            },
        );
        write_atomic(&cfg_path, &text)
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

/// Every file `install.sh` puts down for a tarball install.
pub const TARBALL_FILES: &[&str] = &[
    "/usr/local/bin/tdpd",
    "/usr/local/bin/tdpctl",
    "/usr/local/bin/tdp-tray",
    "/usr/local/bin/tdp-gui",
    "/etc/systemd/system/tdpd.service",
    "/etc/sysusers.d/ryzen-tdp-manager.conf",
    "/etc/xdg/autostart/tdp-tray.desktop",
    "/usr/local/share/icons/hicolor/256x256/apps/ryzen-tdp-manager.png",
    "/usr/local/share/applications/tdp-gui.desktop",
    "/usr/share/polkit-1/actions/io.github.isaiah76.ryzen-tdp-manager.policy",
];

/// Config and state directories, removed on any install type.
pub const REMOVED_DIRS: &[&str] = &["/etc/ryzen-tdp-manager", "/var/lib/ryzen-tdp-manager"];

/// Runs a command that must succeed, unless its output contains one of
/// `tolerate` (the thing it would change is already gone).
fn step(r: &mut dyn Runner, prog: &str, args: &[&str], tolerate: &[&str]) -> anyhow::Result<()> {
    let cmd = format!("{prog} {}", args.join(" "));
    let (ok, out) = r
        .run(prog, args)
        .with_context(|| format!("cannot run {cmd}"))?;
    if ok || tolerate.iter().any(|t| out.contains(t)) {
        return Ok(());
    }
    bail!("`{cmd}` failed: {out}")
}

/// Ignores a missing file or directory.
fn missing_ok(res: std::io::Result<()>, path: &Path) -> anyhow::Result<()> {
    res.or_else(|e| match e.kind() {
        std::io::ErrorKind::NotFound => Ok(()),
        _ => Err(e),
    })
    .with_context(|| format!("cannot remove {}", path.display()))
}

/// Removes the service, the files, the config and state, and the tdp group.
/// `exe` is this program, used to ask pacman whether a package owns it.
/// Stops at the first step that fails.
pub fn uninstall(p: &Paths, exe: &Path, r: &mut dyn Runner) -> anyhow::Result<()> {
    step(
        r,
        "systemctl",
        &["disable", "--now", SERVICE],
        &["not loaded", "does not exist"],
    )?;

    // Without pacman, or when no package owns tdpctl, it was a tarball install.
    let exe = exe.to_string_lossy();
    let owner = match r.run("pacman", &["-Qqo", &exe]) {
        Ok((true, out)) if !out.trim().is_empty() => Some(out.trim().to_owned()),
        _ => None,
    };
    if let Some(name) = owner {
        step(r, "pacman", &["-Rn", "--noconfirm", &name], &[])?;
    } else {
        for f in TARBALL_FILES {
            let path = p.at(f);
            missing_ok(std::fs::remove_file(&path), &path)?;
        }
        step(r, "systemctl", &["daemon-reload"], &[])?;
    }

    for d in REMOVED_DIRS {
        let path = p.at(d);
        missing_ok(std::fs::remove_dir_all(&path), &path)?;
    }
    step(r, "groupdel", &[TDP_GROUP], &["does not exist"])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct FakeRunner {
        calls: Vec<String>,
        fail: Vec<&'static str>,
        /// Fixed replies `(command prefix, ok, output)`; the first match wins.
        replies: Vec<(&'static str, bool, &'static str)>,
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
            let cmd = self.calls.last().unwrap();
            if let Some((_, ok, out)) = self.replies.iter().find(|(c, ..)| cmd.starts_with(c)) {
                return Ok((*ok, (*out).into()));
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
    fn repair_keeps_force_when_replacing_config() {
        let old = DEFAULT_CONFIG_TOML
            .replace("force = false", "force = true")
            .replacen("temp_c = ", "temp_c = 99 #", 1);
        let p = root("keep-force", Some(&old), "tdp:x:964:isaiah\n");
        let cfg = tdp_core::DEFAULT_CONFIG_PATH;
        assert!(Config::parse(&old).is_ok());
        assert!(!config_ok(&p.at(cfg), CpuClass::Unknown));
        let mut r = FakeRunner::default();
        repair(&p, Some("isaiah"), CpuClass::Unknown, &mut r).unwrap();
        assert_eq!(read(&p, &format!("{cfg}.broken")), old);
        let new = Config::load(&p.at(cfg)).unwrap();
        assert!(new.advanced.force);
        assert!(tdp_core::validate::validate_for_cpu(&new, CpuClass::Unknown).is_ok());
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

    /// A root with every file and directory the uninstaller removes.
    fn installed(name: &str) -> Paths {
        let p = root(name, None, "");
        for f in TARBALL_FILES {
            std::fs::create_dir_all(p.at(f).parent().unwrap()).unwrap();
            std::fs::write(p.at(f), "x").unwrap();
        }
        for d in REMOVED_DIRS {
            std::fs::create_dir_all(p.at(d)).unwrap();
            std::fs::write(p.at(d).join("file"), "x").unwrap();
        }
        p
    }

    const EXE: &str = "/usr/local/bin/tdpctl";

    #[test]
    fn uninstall_tarball_removes_every_file() {
        let p = installed("un-tarball");
        let mut r = FakeRunner {
            replies: vec![("pacman", false, "error: No package owns it")],
            ..Default::default()
        };
        uninstall(&p, Path::new(EXE), &mut r).unwrap();
        for f in TARBALL_FILES.iter().chain(REMOVED_DIRS) {
            assert!(!p.at(f).exists(), "{f} is still there");
        }
        assert_eq!(
            r.calls,
            [
                "systemctl disable --now tdpd.service",
                "pacman -Qqo /usr/local/bin/tdpctl",
                "systemctl daemon-reload",
                "groupdel tdp",
            ]
        );
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn uninstall_pacman_uses_owner_name() {
        let p = installed("un-pacman");
        let mut r = FakeRunner {
            replies: vec![("pacman -Qqo", true, "ryzen-tdp-manager-bin\n")],
            ..Default::default()
        };
        uninstall(&p, Path::new(EXE), &mut r).unwrap();
        assert!(
            r.calls
                .contains(&"pacman -Rn --noconfirm ryzen-tdp-manager-bin".into())
        );
        assert!(!r.calls.iter().any(|c| c.contains("-Rns")));
        assert!(p.at(TARBALL_FILES[0]).exists());
        assert!(!p.at(REMOVED_DIRS[0]).exists());
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn uninstall_stops_at_first_failed_step() {
        let p = installed("un-stops");
        let mut r = FakeRunner {
            replies: vec![
                ("pacman -Qqo", true, "ryzen-tdp-manager"),
                ("pacman -Rn", false, "boom"),
            ],
            ..Default::default()
        };
        let err = uninstall(&p, Path::new(EXE), &mut r).unwrap_err();
        assert!(err.to_string().contains("pacman"), "{err}");
        assert!(!r.calls.iter().any(|c| c.starts_with("groupdel")));
        assert!(REMOVED_DIRS.iter().all(|d| p.at(d).exists()));
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn uninstall_stops_when_service_cannot_be_disabled() {
        let p = installed("un-disable");
        let mut r = FakeRunner {
            replies: vec![("systemctl disable", false, "Failed to connect to bus")],
            ..Default::default()
        };
        assert!(uninstall(&p, Path::new(EXE), &mut r).is_err());
        assert_eq!(r.calls.len(), 1);
        assert!(p.at(TARBALL_FILES[0]).exists());
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn uninstall_tolerates_missing_files_and_group() {
        let p = root("un-missing", None, "");
        let mut r = FakeRunner {
            replies: vec![
                ("systemctl disable", false, "Unit tdpd.service not loaded."),
                ("pacman", false, "error: No package owns it"),
                ("groupdel", false, "groupdel: group 'tdp' does not exist"),
            ],
            ..Default::default()
        };
        uninstall(&p, Path::new(EXE), &mut r).unwrap();
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn tarball_list_matches_install_sh() {
        let sh = include_str!("../../../install.sh");
        for f in TARBALL_FILES {
            let name = f.rsplit('/').next().unwrap();
            if f.starts_with("/usr/local/bin/") {
                continue;
            }
            assert!(sh.contains(name), "install.sh never installs {name}");
        }
        assert!(sh.contains("{tdpd,tdpctl,tdp-tray}"));
        assert!(sh.contains("tdp-gui\""));
        for bin in ["tdpd", "tdpctl", "tdp-tray", "tdp-gui"] {
            assert!(TARBALL_FILES.contains(&format!("/usr/local/bin/{bin}").as_str()));
        }
        // Not ours (ryzenadj), a directory (-t), or covered by the name check above.
        let skip = ["/usr/local/bin/", "/usr/local/bin/ryzenadj", "$dest"];
        for line in sh.lines().map(str::trim) {
            if !line.starts_with("sudo install -D") {
                continue;
            }
            let dest = line
                .rsplit(' ')
                .next()
                .unwrap()
                .trim_matches('"')
                .replace("$PREFIX", "/usr/local")
                .replace("$CONFIG", "/etc/ryzen-tdp-manager/config.toml")
                .replace("$POLICY", "io.github.isaiah76.ryzen-tdp-manager.policy");
            if skip.contains(&dest.as_str()) {
                continue;
            }
            let known = TARBALL_FILES.contains(&dest.as_str())
                || REMOVED_DIRS.iter().any(|d| dest.starts_with(d));
            assert!(
                known,
                "install.sh installs {dest}, which uninstall does not remove"
            );
        }
    }
}
