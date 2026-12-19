//! `tdpctl repair` and `tdpctl restart`: root-only service commands that
//! tdp-gui runs through pkexec, and `tdpctl uninstall`.

use anyhow::{Context, bail};
use std::path::{Path, PathBuf};
use std::process::Command;
use tdp_core::access::{self, PowerAccess};
use tdp_core::config::{Config, DEFAULT_CONFIG_TOML, render};
use tdp_core::cpu::CpuClass;
use tdp_core::health::{self, TDP_GROUP, config_ok, cpu_supported, group_members, user_name};
use tdp_core::validate::validate_for_cpu;
use tdp_core::write_atomic;

pub const SERVICE: &str = "tdpd.service";

/// Runs a program. Returns whether it succeeded, plus its stdout and stderr.
pub trait Runner {
    fn run(&mut self, prog: &str, args: &[&str]) -> std::io::Result<(bool, String)>;
}

pub struct SystemRunner;

impl Runner for SystemRunner {
    fn run(&mut self, prog: &str, args: &[&str]) -> std::io::Result<(bool, String)> {
        // Force English output so `step()`'s tolerate strings match on any locale,
        // and include sbin dirs so pkexec/sudo callers find GRUB tools.
        let path = health::with_system_dirs(&std::env::var("PATH").unwrap_or_default());
        let out = Command::new(prog)
            .args(args)
            .env("LC_ALL", "C")
            .env("PATH", path)
            .output()?;
        let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&out.stderr));
        Ok((out.status.success(), text.trim().to_owned()))
    }
}

/// The file system root, so tests can use a temp dir instead of `/`.
pub struct Paths {
    pub root: PathBuf,
    /// Where to look for programs, as in `$PATH`. Tests point it at a temp dir.
    pub path: String,
}

impl Paths {
    pub fn system() -> Self {
        // pkexec and sudo give a short PATH.
        let path = std::env::var("PATH").unwrap_or_default();
        Self {
            root: "/".into(),
            path: health::with_system_dirs(&path),
        }
    }

    fn has_program(&self, name: &str) -> bool {
        health::find_in_dirs(name, &self.path).is_some()
    }

    /// Whether `enable_power_access` has a boot loader tool to work with.
    pub fn can_edit_boot(&self) -> bool {
        health::boot_tool(&self.root, &self.path)
    }

    /// Joins an absolute path onto the root.
    pub fn at(&self, abs: &str) -> PathBuf {
        self.root.join(abs.trim_start_matches('/'))
    }
}

fn so_far(done: &[String]) -> String {
    if done.is_empty() {
        "nothing fixed yet".to_owned()
    } else {
        format!("fixed so far: {}", done.join("; "))
    }
}

/// Adds what was fixed before to an error, when anything was.
fn after(msg: String, done: &[String]) -> anyhow::Error {
    if done.is_empty() {
        anyhow::anyhow!(msg)
    } else {
        anyhow::anyhow!("{msg} ({})", so_far(done))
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
    bail!("`{cmd}` failed ({}): {out}", so_far(done))
}

pub fn restart(r: &mut dyn Runner) -> anyhow::Result<()> {
    step(r, "systemctl", &["restart", SERVICE], &[])
}

/// The name for the uid pkexec or sudo passed on, or why there is none.
fn caller(uid: Option<&str>) -> Result<String, String> {
    let uid = uid.ok_or("run through pkexec or sudo")?;
    uid.parse()
        .ok()
        .and_then(user_name)
        .ok_or_else(|| format!("no user has uid {uid}"))
}

/// The user that ran pkexec or sudo, or why it is unknown.
pub fn invoking_user() -> Result<String, String> {
    let uid = std::env::var("PKEXEC_UID").or_else(|_| std::env::var("SUDO_UID"));
    caller(uid.ok().as_deref())
}

/// The default config, keeping `old`'s `force` and envelope overrides so
/// tdpd still starts. Drops the overrides when they are what is broken.
fn replacement(old: Option<Config>, class: CpuClass) -> String {
    let Some(old) = old else {
        return DEFAULT_CONFIG_TOML.to_owned();
    };
    let mut cfg = Config::builtin();
    cfg.advanced = old.advanced;
    cfg.envelope = old.envelope;
    if validate_for_cpu(&cfg, class).is_err() {
        cfg.envelope = Config::builtin().envelope;
    }
    if cfg == Config::builtin() {
        DEFAULT_CONFIG_TOML.to_owned()
    } else {
        render(&cfg)
    }
}

/// Fixes the config, the service and the group, in that order. Returns one
/// line per fix. Stops at the first fix that fails. `user` is who to add to
/// the tdp group, or why that is skipped. On NixOS, configuration.nix owns
/// the service, the groups and the boot loader, so for those it adds a line
/// saying what to set there instead.
pub fn repair(
    p: &Paths,
    user: Result<&str, &str>,
    class: CpuClass,
    kernel_param: bool,
    access: PowerAccess,
    r: &mut dyn Runner,
) -> anyhow::Result<Vec<String>> {
    let mut done = Vec::new();
    // Kept apart so errors list only real fixes as "fixed so far".
    let mut manual = Vec::new();
    let nixos = health::nixos(&p.root);

    let cfg_path = p.at(tdp_core::DEFAULT_CONFIG_PATH);
    let mut config_fixed = false;
    let old = Config::load(&cfg_path).ok();
    if cpu_supported(class, old.as_ref()) && !config_ok(&cfg_path, class) {
        let mut line = "wrote the default config".to_owned();
        if cfg_path.exists() {
            // A copy, so a failed write below leaves the old file in place.
            let mut broken = cfg_path.as_os_str().to_owned();
            broken.push(".broken");
            std::fs::copy(&cfg_path, &broken)
                .with_context(|| format!("cannot copy {}", cfg_path.display()))?;
            line = "saved the broken config as config.toml.broken and wrote the defaults".into();
        }
        let text = replacement(old, class);
        if let Some(dir) = cfg_path.parent() {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("cannot create {}", dir.display()))?;
        }
        write_atomic(&cfg_path, &text)
            .with_context(|| format!("cannot write {}", cfg_path.display()))?;
        done.push(line);
        config_fixed = true;
    }

    let enabled = r
        .run("systemctl", &["is-enabled", "--quiet", SERVICE])
        .context("cannot run systemctl is-enabled")?
        .0;
    if !enabled && nixos {
        manual.push(format!(
            "not fixed: {SERVICE} is not enabled; enable it with \
             `services.ryzen-power-manager.enable = true;` in configuration.nix, \
             then run `nixos-rebuild switch`"
        ));
    } else if !enabled {
        must(r, &done, "systemctl", &["enable", SERVICE])?;
        done.push(format!("enabled {SERVICE}"));
    }
    let active = r
        .run("systemctl", &["is-active", "--quiet", SERVICE])
        .context("cannot run systemctl is-active")?
        .0;
    // A fixed config only takes effect after the daemon restarts. On NixOS
    // a service that is not enabled has no unit to restart.
    if (enabled || !nixos) && (!active || config_fixed) {
        must(r, &done, "systemctl", &["restart", SERVICE])?;
        done.push(format!("restarted {SERVICE}"));
    }

    match user {
        Err(why) => done.push(format!("skipped the tdp group: {why}")),
        Ok(u) => {
            let etc_group = std::fs::read_to_string(p.at("/etc/group")).unwrap_or_default();
            let member = group_members(&etc_group, TDP_GROUP).iter().any(|m| m == u);
            if !member && nixos {
                // nixos-rebuild rewrites group members from configuration.nix.
                manual.push(format!(
                    "not fixed: {u} is not in the {TDP_GROUP} group; add \
                     `users.users.{u}.extraGroups = [ \"{TDP_GROUP}\" ];` to configuration.nix, \
                     then run `nixos-rebuild switch` and log in again"
                ));
            } else if !member {
                // gpasswd finds the user through NSS; usermod needs them in /etc/passwd.
                must(r, &done, "gpasswd", &["-a", u, TDP_GROUP])?;
                done.push(format!("added {u} to the {TDP_GROUP} group"));
            }
        }
    }
    if kernel_param && access == PowerAccess::NotSetUp && nixos {
        manual.push(
            "not fixed: power limits need iomem=relaxed; set \
             `services.ryzen-power-manager.iomemRelaxed = true;` (or \
             `boot.kernelParams = [ \"iomem=relaxed\" ];`) in configuration.nix, \
             run `nixos-rebuild switch`, then restart the computer"
                .into(),
        );
    }
    // The same rule as the Repair row: with no tool the row is not fixable.
    if kernel_param && access == PowerAccess::NotSetUp && !nixos && p.can_edit_boot() {
        let line = enable_power_access_after(p, &done, r)?;
        done.push(line);
    }
    done.extend(manual);
    Ok(done)
}

/// What to do by hand when no boot loader tool is available.
const MANUAL: &str = "Add iomem=relaxed to your boot loader, then restart";

/// Adds `iomem=relaxed` to the boot loader so ryzenadj can reach the power
/// limits after a restart. Returns the line to show.
#[cfg(test)] // `repair` is the only caller; tests run the fix alone
pub fn enable_power_access(p: &Paths, r: &mut dyn Runner) -> anyhow::Result<String> {
    enable_power_access_after(p, &[], r)
}

/// [`enable_power_access`] for `repair`: errors name the fixes in `done`.
fn enable_power_access_after(
    p: &Paths,
    done: &[String],
    r: &mut dyn Runner,
) -> anyhow::Result<String> {
    const DONE: &str = "added iomem=relaxed to the boot loader; restart to enable power limits";
    if p.has_program("grubby") {
        must(
            r,
            done,
            "grubby",
            &["--update-kernel=ALL", "--args=iomem=relaxed"],
        )?;
        return Ok(DONE.into());
    }
    let grub = p.at("/etc/default/grub");
    let regenerate: Option<(&str, &[&str])> = [
        ("update-grub", &[][..]),
        ("grub2-mkconfig", &["-o", "/boot/grub2/grub.cfg"][..]),
        ("grub-mkconfig", &["-o", "/boot/grub/grub.cfg"][..]),
    ]
    .into_iter()
    .find(|(tool, _)| p.has_program(tool));
    let Some((tool, args)) = regenerate.filter(|_| grub.is_file()) else {
        return Err(after(MANUAL.into(), done));
    };

    // An unreadable file is an error, never an empty one: writing from empty
    // text would wipe the user's GRUB settings.
    let old = std::fs::read_to_string(&grub).map_err(|e| {
        after(
            format!("cannot read {}: {e}; {MANUAL}", grub.display()),
            done,
        )
    })?;
    let new =
        access::add_iomem_param(&old).map_err(|why| after(format!("{why}; {MANUAL}"), done))?;
    if new == old {
        return Ok("iomem=relaxed is already set; restart to enable power limits".into());
    }
    let mut backup = grub.as_os_str().to_owned();
    backup.push(".before-iomem");
    let backup = PathBuf::from(backup);
    if !backup.exists() {
        std::fs::copy(&grub, &backup)
            .map_err(|e| after(format!("cannot copy {}: {e}", grub.display()), done))?;
    }
    write_atomic(&grub, &new)
        .map_err(|e| after(format!("cannot write {}: {e}", grub.display()), done))?;
    let mut done = done.to_vec();
    done.push(format!("added iomem=relaxed to {}", grub.display()));
    must(r, &done, tool, args)?;
    Ok(DONE.into())
}

/// Every file `install.sh` puts down for a tarball install. tdpctl and the
/// polkit policy come last, so a failed uninstall can run again.
pub const TARBALL_FILES: &[&str] = &[
    "/usr/local/bin/tdpd",
    "/usr/local/bin/tdp-tray",
    "/usr/local/bin/tdp-gui",
    "/etc/systemd/system/tdpd.service",
    "/etc/sysusers.d/ryzen-power-manager.conf",
    "/etc/xdg/autostart/tdp-tray.desktop",
    "/etc/systemd/user/graphical-session.target.wants/tdp-tray.service",
    "/etc/systemd/user/tdp-tray.service",
    "/usr/local/share/icons/hicolor/256x256/apps/ryzen-power-manager.png",
    "/usr/local/share/applications/tdp-gui.desktop",
    "/usr/local/bin/tdpctl",
    "/usr/share/polkit-1/actions/io.github.iceyio.ryzen-power-manager.policy",
];

/// How many of `TARBALL_FILES`, at the end, are removed after daemon-reload.
const KEPT_TO_LAST: usize = 2;

/// Config and state directories, removed on any install type.
pub const REMOVED_DIRS: &[&str] = &["/etc/ryzen-power-manager", "/var/lib/ryzen-power-manager"];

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

/// How each package manager names the package that owns a file, and how it
/// removes that package. Asked in order; no owner means a tarball install.
const PACKAGE_MANAGERS: &[(&str, &[&str], &str, &[&str])] = &[
    ("pacman", &["-Qqo"], "pacman", &["-Rn", "--noconfirm"]),
    ("dpkg-query", &["-S"], "dpkg", &["--purge"]),
    (
        "rpm",
        &["-qf", "--queryformat", "%{NAME}\n"],
        "rpm",
        &["-e"],
    ),
];

/// The package that owns `exe`, from the owner query's output: its first
/// line, which is stdout (stderr follows it). `dpkg-query -S` prints
/// `name: <exe>`.
fn owner_name(out: &str, exe: &str) -> anyhow::Result<String> {
    let line = out.lines().next().unwrap_or("");
    let name = line
        .strip_suffix(exe)
        .and_then(|l| l.strip_suffix(": "))
        .unwrap_or(line)
        .trim();
    let valid = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "@._+-".contains(c));
    if !valid {
        bail!("cannot tell which package owns tdpctl: {out}");
    }
    Ok(name.to_owned())
}

/// Removes the service, the config and state, the tdp group, then the
/// files. `exe` is this program, used to ask the package manager whether a
/// package owns it. Stops at the first step that fails; tdpctl goes last, so running it
/// again finishes the job.
pub fn uninstall(p: &Paths, exe: &Path, r: &mut dyn Runner) -> anyhow::Result<()> {
    if health::nixos(&p.root) {
        bail!(
            "on NixOS, remove services.ryzen-power-manager from configuration.nix \
             and run nixos-rebuild switch"
        );
    }
    step(
        r,
        "systemctl",
        &["disable", "--now", SERVICE],
        &["not loaded", "does not exist"],
    )?;
    for d in REMOVED_DIRS {
        let path = p.at(d);
        missing_ok(std::fs::remove_dir_all(&path), &path)?;
    }
    step(r, "groupdel", &[TDP_GROUP], &["does not exist"])?;

    // When no package owns tdpctl, it was a tarball install.
    let exe = exe.to_string_lossy();
    for (query, query_args, remover, remove_args) in PACKAGE_MANAGERS {
        let args: Vec<&str> = query_args.iter().copied().chain([&*exe]).collect();
        if let Ok((true, out)) = r.run(query, &args) {
            let name = owner_name(&out, &exe)?;
            let args: Vec<&str> = remove_args.iter().copied().chain([&*name]).collect();
            return step(r, remover, &args, &[]);
        }
    }
    let remove = |files: &[&str]| -> anyhow::Result<()> {
        for f in files {
            let path = p.at(f);
            missing_ok(std::fs::remove_file(&path), &path)?;
        }
        Ok(())
    };
    let (first, last) = TARBALL_FILES.split_at(TARBALL_FILES.len() - KEPT_TO_LAST);
    remove(first)?;
    step(r, "systemctl", &["daemon-reload"], &[])?;
    remove(last)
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
        let p = Paths {
            root,
            path: String::new(),
        };
        std::fs::create_dir_all(p.at("/etc/ryzen-power-manager")).unwrap();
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
        let lines = repair(
            &p,
            Ok("isaiah"),
            CpuClass::U,
            false,
            PowerAccess::NotSetUp,
            &mut r,
        )
        .unwrap();
        assert!(r.calls.contains(&"systemctl restart tdpd.service".into()));
        assert!(r.calls.contains(&"gpasswd -a isaiah tdp".into()));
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
        let lines = repair(
            &p,
            Ok("isaiah"),
            CpuClass::U,
            false,
            PowerAccess::NotSetUp,
            &mut r,
        )
        .unwrap();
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
        repair(
            &p,
            Ok("isaiah"),
            CpuClass::U,
            false,
            PowerAccess::Available,
            &mut r,
        )
        .unwrap();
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
        repair(
            &p,
            Ok("isaiah"),
            CpuClass::Unknown,
            false,
            PowerAccess::Available,
            &mut r,
        )
        .unwrap();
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
        let lines = repair(
            &p,
            Ok("isaiah"),
            CpuClass::Desktop,
            false,
            PowerAccess::Available,
            &mut r,
        )
        .unwrap();
        assert!(lines.is_empty(), "{lines:?}");
        assert_eq!(read(&p, tdp_core::DEFAULT_CONFIG_PATH), "not toml");
        assert!(!p.at("/etc/ryzen-power-manager/config.toml.broken").exists());
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn repair_creates_missing_config_directory() {
        let p = root("missing-dir", None, "tdp:x:964:isaiah\n");
        std::fs::remove_dir_all(p.at("/etc/ryzen-power-manager")).unwrap();
        let mut r = FakeRunner::default();
        let lines = repair(
            &p,
            Ok("isaiah"),
            CpuClass::U,
            false,
            PowerAccess::NotSetUp,
            &mut r,
        )
        .unwrap();
        assert_eq!(
            lines,
            ["wrote the default config", "restarted tdpd.service"]
        );
        assert_eq!(read(&p, tdp_core::DEFAULT_CONFIG_PATH), DEFAULT_CONFIG_TOML);
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn repair_reports_failed_fix() {
        let p = root("failed", Some(DEFAULT_CONFIG_TOML), "tdp:x:964:\n");
        let mut r = FakeRunner {
            inactive: true,
            fail: vec!["gpasswd"],
            ..Default::default()
        };
        let err = repair(
            &p,
            Ok("isaiah"),
            CpuClass::U,
            false,
            PowerAccess::Available,
            &mut r,
        )
        .unwrap_err();
        let text = err.to_string();
        assert!(text.contains("gpasswd"), "{text}");
        assert!(text.contains("restarted tdpd.service"), "{text}");
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    const GRUB: &str = "/etc/default/grub";
    const BACKUP: &str = "/etc/default/grub.before-iomem";
    const OLD_GRUB: &str = "GRUB_TIMEOUT=5\nGRUB_CMDLINE_LINUX_DEFAULT=\"quiet splash\"\n";

    /// A root with `/etc/default/grub` and a fake `bin` holding `tools`.
    fn boot_root(name: &str, grub: Option<&str>, tools: &[&str]) -> Paths {
        let mut p = root(name, None, "");
        let bin = p.at("/fakebin");
        std::fs::create_dir_all(&bin).unwrap();
        for t in tools {
            std::fs::write(bin.join(t), "").unwrap();
        }
        p.path = bin.display().to_string();
        if let Some(g) = grub {
            std::fs::create_dir_all(p.at("/etc/default")).unwrap();
            std::fs::write(p.at(GRUB), g).unwrap();
        }
        p
    }

    #[test]
    fn enable_power_access_grubby() {
        let p = boot_root("grubby", Some(OLD_GRUB), &["grubby", "update-grub"]);
        let mut r = FakeRunner::default();
        let line = enable_power_access(&p, &mut r).unwrap();
        assert_eq!(
            line,
            "added iomem=relaxed to the boot loader; restart to enable power limits"
        );
        assert_eq!(r.calls, ["grubby --update-kernel=ALL --args=iomem=relaxed"]);
        assert_eq!(
            read(&p, GRUB),
            OLD_GRUB,
            "grubby leaves the GRUB file alone"
        );
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn enable_power_access_grub_file() {
        let p = boot_root(
            "grub-file",
            Some(OLD_GRUB),
            &["update-grub", "grub-mkconfig"],
        );
        let mut r = FakeRunner::default();
        enable_power_access(&p, &mut r).unwrap();
        assert_eq!(
            read(&p, GRUB),
            "GRUB_TIMEOUT=5\nGRUB_CMDLINE_LINUX_DEFAULT=\"quiet splash iomem=relaxed\"\n"
        );
        assert_eq!(read(&p, BACKUP), OLD_GRUB);
        assert_eq!(r.calls, ["update-grub "]);
        // A second run, on a file that lacks the parameter again, keeps the
        // first backup.
        std::fs::write(p.at(GRUB), "GRUB_CMDLINE_LINUX_DEFAULT=\"\"\n").unwrap();
        enable_power_access(&p, &mut r).unwrap();
        assert_eq!(read(&p, BACKUP), OLD_GRUB);
        assert_eq!(
            read(&p, GRUB),
            "GRUB_CMDLINE_LINUX_DEFAULT=\"iomem=relaxed\"\n"
        );
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn enable_power_access_picks_the_first_grub_tool() {
        let p = boot_root(
            "grub-order",
            Some(OLD_GRUB),
            &["grub-mkconfig", "grub2-mkconfig"],
        );
        let mut r = FakeRunner::default();
        enable_power_access(&p, &mut r).unwrap();
        assert_eq!(r.calls, ["grub2-mkconfig -o /boot/grub2/grub.cfg"]);
        let p2 = boot_root("grub-last", Some(OLD_GRUB), &["grub-mkconfig"]);
        let mut r = FakeRunner::default();
        enable_power_access(&p2, &mut r).unwrap();
        assert_eq!(r.calls, ["grub-mkconfig -o /boot/grub/grub.cfg"]);
        std::fs::remove_dir_all(&p.root).unwrap();
        std::fs::remove_dir_all(&p2.root).unwrap();
    }

    #[test]
    fn enable_power_access_leaves_a_set_parameter_alone() {
        let set = "GRUB_CMDLINE_LINUX_DEFAULT=\"quiet iomem=relaxed\"\n";
        let p = boot_root("already", Some(set), &["update-grub"]);
        let mut r = FakeRunner::default();
        enable_power_access(&p, &mut r).unwrap();
        assert_eq!(r.calls, Vec::<String>::new());
        assert_eq!(read(&p, GRUB), set);
        assert!(!p.at(BACKUP).exists());
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn enable_power_access_refuses_unquoted() {
        let odd = "GRUB_CMDLINE_LINUX_DEFAULT=quiet\n";
        let p = boot_root("unquoted", Some(odd), &["update-grub"]);
        let mut r = FakeRunner::default();
        let err = enable_power_access(&p, &mut r).unwrap_err().to_string();
        assert!(err.contains(MANUAL), "{err}");
        assert_eq!(read(&p, GRUB), odd);
        assert!(!p.at(BACKUP).exists());
        assert_eq!(r.calls, Vec::<String>::new());
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn enable_power_access_no_tool() {
        // GRUB's file but no tool, then a tool but no file: nothing is written.
        let p = boot_root("no-tool", Some(OLD_GRUB), &[]);
        let mut r = FakeRunner::default();
        assert_eq!(
            enable_power_access(&p, &mut r).unwrap_err().to_string(),
            MANUAL
        );
        assert_eq!(r.calls, Vec::<String>::new());
        assert_eq!(read(&p, GRUB), OLD_GRUB);
        assert!(!p.at(BACKUP).exists());
        let p2 = boot_root("no-file", None, &["update-grub"]);
        assert_eq!(
            enable_power_access(&p2, &mut r).unwrap_err().to_string(),
            MANUAL
        );
        assert_eq!(r.calls, Vec::<String>::new());
        std::fs::remove_dir_all(&p.root).unwrap();
        std::fs::remove_dir_all(&p2.root).unwrap();
    }

    #[test]
    fn enable_power_access_errors_when_the_file_cannot_be_read() {
        let p = boot_root("unreadable", None, &["update-grub"]);
        // Present, but not text: never treated as an empty file.
        std::fs::create_dir_all(p.at("/etc/default")).unwrap();
        std::fs::write(p.at(GRUB), [0xff, 0xfe]).unwrap();
        let mut r = FakeRunner::default();
        let err = enable_power_access(&p, &mut r).unwrap_err().to_string();
        assert!(err.contains("cannot read"), "{err}");
        assert_eq!(r.calls, Vec::<String>::new());
        assert!(!p.at(BACKUP).exists());
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn enable_power_access_reports_a_failed_regenerate() {
        let p = boot_root("regen-fails", Some(OLD_GRUB), &["update-grub"]);
        let mut r = FakeRunner {
            fail: vec!["update-grub"],
            ..Default::default()
        };
        let err = enable_power_access(&p, &mut r).unwrap_err().to_string();
        assert!(
            err.contains("update-grub") && err.contains("iomem=relaxed"),
            "{err}"
        );
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn repair_skips_kernel_param_without_consent() {
        let p = boot_root("no-consent", Some(OLD_GRUB), &["grubby", "update-grub"]);
        let mut r = FakeRunner::default();
        let lines = repair(
            &p,
            Ok("isaiah"),
            CpuClass::U,
            false,
            PowerAccess::NotSetUp,
            &mut r,
        )
        .unwrap();
        assert!(
            !r.calls
                .iter()
                .any(|c| c.contains("grub") || c.contains("iomem")),
            "{:?}",
            r.calls
        );
        assert!(!lines.iter().any(|l| l.contains("iomem")), "{lines:?}");
        assert_eq!(read(&p, GRUB), OLD_GRUB);
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    /// A boot root whose service is disabled, so repair has an earlier fix.
    fn repair_boot(
        p: &Paths,
        kernel_param: bool,
        access: PowerAccess,
        r: &mut FakeRunner,
    ) -> anyhow::Result<Vec<String>> {
        std::fs::write(p.at("/etc/group"), "tdp:x:964:isaiah\n").unwrap();
        std::fs::create_dir_all(p.at("/etc/ryzen-power-manager")).unwrap();
        std::fs::write(p.at(tdp_core::DEFAULT_CONFIG_PATH), DEFAULT_CONFIG_TOML).unwrap();
        repair(p, Ok("isaiah"), CpuClass::U, kernel_param, access, r)
    }

    #[test]
    fn repair_without_a_boot_tool_keeps_earlier_fixes() {
        let p = boot_root("repair-no-tool", Some(OLD_GRUB), &[]);
        let mut r = FakeRunner {
            disabled: true,
            ..Default::default()
        };
        let lines = repair_boot(&p, true, PowerAccess::NotSetUp, &mut r).unwrap();
        assert_eq!(lines, ["enabled tdpd.service"]);
        assert!(!r.calls.iter().any(|c| c.contains("grub")), "{:?}", r.calls);
        assert_eq!(read(&p, GRUB), OLD_GRUB);
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn repair_runs_the_boot_fix_last() {
        let p = boot_root("repair-last", Some(OLD_GRUB), &["grubby"]);
        let mut r = FakeRunner {
            disabled: true,
            ..Default::default()
        };
        let lines = repair_boot(&p, true, PowerAccess::NotSetUp, &mut r).unwrap();
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[1].contains("iomem=relaxed"), "{lines:?}");
        assert_eq!(
            r.calls.last().unwrap(),
            "grubby --update-kernel=ALL --args=iomem=relaxed"
        );
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn repair_leaves_boot_loader_when_restart_is_pending() {
        let p = boot_root("repair-pending", Some(OLD_GRUB), &["grubby"]);
        let mut r = FakeRunner::default();
        for access in [PowerAccess::RestartPending, PowerAccess::Available] {
            repair_boot(&p, true, access, &mut r).unwrap();
        }
        assert!(
            !r.calls.iter().any(|c| c.contains("grubby")),
            "{:?}",
            r.calls
        );
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn boot_fix_failure_names_earlier_fixes() {
        let p = boot_root("repair-grubby-fails", Some(OLD_GRUB), &["grubby"]);
        let mut r = FakeRunner {
            disabled: true,
            fail: vec!["grubby"],
            ..Default::default()
        };
        let err = repair_boot(&p, true, PowerAccess::NotSetUp, &mut r)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("grubby") && err.contains("enabled tdpd.service"),
            "{err}"
        );
        // The same for the GRUB-file path, which fails before any command.
        let odd = boot_root(
            "repair-odd-grub",
            Some("GRUB_CMDLINE_LINUX_DEFAULT=x\n"),
            &["update-grub"],
        );
        let mut r = FakeRunner {
            disabled: true,
            ..Default::default()
        };
        let err = repair_boot(&odd, true, PowerAccess::NotSetUp, &mut r)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains(MANUAL) && err.contains("enabled tdpd.service"),
            "{err}"
        );
        std::fs::remove_dir_all(&p.root).unwrap();
        std::fs::remove_dir_all(&odd.root).unwrap();
    }

    #[test]
    fn caller_from_uid() {
        assert_eq!(caller(None), Err("run through pkexec or sudo".into()));
        assert_eq!(caller(Some("0")), Ok("root".into()));
        assert_eq!(
            caller(Some("4294967294")),
            Err("no user has uid 4294967294".into())
        );
        assert_eq!(caller(Some("x")), Err("no user has uid x".into()));
    }

    #[test]
    fn unknown_caller_skips_group_with_reason() {
        let p = root("no-user", Some(DEFAULT_CONFIG_TOML), "tdp:x:964:\n");
        let mut r = FakeRunner::default();
        let lines = repair(
            &p,
            Err("no user has uid 1234"),
            CpuClass::U,
            false,
            PowerAccess::Available,
            &mut r,
        )
        .unwrap();
        assert!(!r.calls.iter().any(|c| c.starts_with("gpasswd")));
        assert_eq!(lines, ["skipped the tdp group: no user has uid 1234"]);
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn repair_drops_a_broken_envelope_but_keeps_force() {
        let mut cfg = Config::builtin();
        cfg.advanced.force = true;
        cfg.envelope.stapm_min_w = Some(50);
        cfg.envelope.stapm_max_w = Some(10);
        cfg.profiles.values_mut().next().unwrap().temp_c = 99;
        let p = root("bad-envelope", Some(&render(&cfg)), "tdp:x:964:isaiah\n");
        let path = p.at(tdp_core::DEFAULT_CONFIG_PATH);
        assert!(!config_ok(&path, CpuClass::Unknown));
        repair(
            &p,
            Ok("isaiah"),
            CpuClass::Unknown,
            false,
            PowerAccess::Available,
            &mut FakeRunner::default(),
        )
        .unwrap();
        let new = Config::load(&path).unwrap();
        assert!(new.advanced.force);
        assert_eq!(new.envelope, Config::builtin().envelope);
        assert!(config_ok(&path, CpuClass::Unknown));
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn repair_keeps_the_config_when_the_write_fails() {
        use std::os::unix::fs::PermissionsExt;
        // Root ignores directory permissions, so this can't fail there.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let p = root("write-fails", Some("not toml"), "tdp:x:964:isaiah\n");
        let cfg = p.at(tdp_core::DEFAULT_CONFIG_PATH);
        let dir = cfg.parent().unwrap().to_owned();
        std::fs::write(dir.join("config.toml.broken"), "").unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let res = repair(
            &p,
            Ok("isaiah"),
            CpuClass::U,
            false,
            PowerAccess::Available,
            &mut FakeRunner::default(),
        );
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(res.is_err());
        assert_eq!(std::fs::read_to_string(&cfg).unwrap(), "not toml");
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn restart_error_names_the_command_only() {
        let mut r = FakeRunner {
            replies: vec![("systemctl restart", false, "Job failed")],
            ..Default::default()
        };
        let text = restart(&mut r).unwrap_err().to_string();
        assert_eq!(text, "`systemctl restart tdpd.service` failed: Job failed");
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

    #[test]
    fn repair_on_nixos_points_at_configuration_nix() {
        let p = boot_root("nixos", Some(OLD_GRUB), &["grubby", "update-grub"]);
        std::fs::write(p.at("/etc/NIXOS"), "").unwrap();
        std::fs::write(p.at("/etc/group"), "tdp:x:964:\n").unwrap();
        let mut r = FakeRunner {
            disabled: true,
            inactive: true,
            ..Default::default()
        };
        let lines = repair(
            &p,
            Ok("isaiah"),
            CpuClass::U,
            true,
            PowerAccess::NotSetUp,
            &mut r,
        )
        .unwrap();
        assert_eq!(
            r.calls,
            [
                "systemctl is-enabled --quiet tdpd.service",
                "systemctl is-active --quiet tdpd.service"
            ]
        );
        assert_eq!(read(&p, GRUB), OLD_GRUB);
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert_eq!(lines[0], "wrote the default config");
        assert!(lines[1].contains("`services.ryzen-power-manager.enable = true;`"));
        assert!(lines[2].contains("`users.users.isaiah.extraGroups = [ \"tdp\" ];`"));
        assert!(lines[3].contains("`services.ryzen-power-manager.iomemRelaxed = true;`"));

        // An enabled but stopped service still restarts.
        let mut r = FakeRunner {
            inactive: true,
            ..Default::default()
        };
        repair(
            &p,
            Ok("isaiah"),
            CpuClass::U,
            false,
            PowerAccess::Available,
            &mut r,
        )
        .unwrap();
        assert!(r.calls.contains(&"systemctl restart tdpd.service".into()));
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    const EXE: &str = "/usr/local/bin/tdpctl";

    /// Replies for a tarball install: no package manager owns tdpctl.
    fn no_owner() -> Vec<(&'static str, bool, &'static str)> {
        vec![
            ("pacman -Qqo", false, "error: No package owns it"),
            ("dpkg-query -S", false, "no path found matching pattern"),
            ("rpm -qf", false, "file is not owned by any package"),
        ]
    }

    #[test]
    fn uninstall_refuses_on_nixos() {
        let p = installed("un-nixos");
        std::fs::write(p.at("/etc/NIXOS"), "").unwrap();
        let mut r = FakeRunner::default();
        let err = uninstall(&p, Path::new(EXE), &mut r).unwrap_err();
        assert!(err.to_string().contains("configuration.nix"), "{err}");
        assert!(r.calls.is_empty(), "{:?}", r.calls);
        for f in TARBALL_FILES.iter().chain(REMOVED_DIRS) {
            assert!(p.at(f).exists(), "{f} was removed");
        }
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn uninstall_tarball_removes_every_file() {
        let p = installed("un-tarball");
        let mut r = FakeRunner {
            replies: no_owner(),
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
                "groupdel tdp",
                "pacman -Qqo /usr/local/bin/tdpctl",
                "dpkg-query -S /usr/local/bin/tdpctl",
                "rpm -qf --queryformat %{NAME}\n /usr/local/bin/tdpctl",
                "systemctl daemon-reload",
            ]
        );
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn uninstall_pacman_uses_owner_name() {
        let p = installed("un-pacman");
        let mut r = FakeRunner {
            replies: vec![("pacman -Qqo", true, "ryzen-power-manager-bin\n")],
            ..Default::default()
        };
        uninstall(&p, Path::new(EXE), &mut r).unwrap();
        assert!(
            r.calls
                .contains(&"pacman -Rn --noconfirm ryzen-power-manager-bin".into())
        );
        assert!(!r.calls.iter().any(|c| c.contains("-Rns")));
        assert!(p.at(TARBALL_FILES[0]).exists());
        assert!(!p.at(REMOVED_DIRS[0]).exists());
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn uninstall_dpkg_and_rpm_remove_their_package() {
        for (reply, removal) in [
            (
                (
                    "dpkg-query -S",
                    true,
                    "ryzen-power-manager: /usr/local/bin/tdpctl",
                ),
                "dpkg --purge ryzen-power-manager",
            ),
            (
                ("rpm -qf", true, "ryzen-power-manager\n"),
                "rpm -e ryzen-power-manager",
            ),
        ] {
            let p = installed("un-native");
            let mut r = FakeRunner {
                // The first matching reply wins.
                replies: [vec![reply], no_owner()].concat(),
                ..Default::default()
            };
            uninstall(&p, Path::new(EXE), &mut r).unwrap();
            assert_eq!(r.calls.last().unwrap(), removal);
            assert!(
                p.at(TARBALL_FILES[0]).exists(),
                "the package removes its files"
            );
            assert!(!p.at(REMOVED_DIRS[0]).exists());
            std::fs::remove_dir_all(&p.root).unwrap();
        }
    }

    #[test]
    fn uninstall_stops_at_first_failed_step() {
        let p = installed("un-stops");
        let mut r = FakeRunner {
            replies: vec![("groupdel", false, "cannot remove the primary group")],
            ..Default::default()
        };
        let err = uninstall(&p, Path::new(EXE), &mut r).unwrap_err();
        assert!(err.to_string().contains("groupdel"), "{err}");
        assert!(!r.calls.iter().any(|c| c.starts_with("pacman")));
        assert!(TARBALL_FILES.iter().all(|f| p.at(f).exists()));
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn uninstall_removes_tdpctl_last_so_it_can_be_retried() {
        let p = installed("un-retry");
        let mut r = FakeRunner {
            replies: [no_owner(), vec![("systemctl daemon-reload", false, "boom")]].concat(),
            ..Default::default()
        };
        assert!(uninstall(&p, Path::new(EXE), &mut r).is_err());
        assert!(REMOVED_DIRS.iter().all(|d| !p.at(d).exists()));
        assert!(r.calls.iter().any(|c| c.starts_with("groupdel")));
        assert!(!p.at("/usr/local/bin/tdpd").exists());
        assert!(p.at("/usr/local/bin/tdpctl").exists());
        assert!(p.at(TARBALL_FILES[TARBALL_FILES.len() - 1]).exists());
        // A retry finishes the job.
        let mut r = FakeRunner {
            replies: no_owner(),
            ..Default::default()
        };
        uninstall(&p, Path::new(EXE), &mut r).unwrap();
        assert!(TARBALL_FILES.iter().all(|f| !p.at(f).exists()));
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn uninstall_reads_only_the_owner_line() {
        let p = installed("un-owner-line");
        let mut r = FakeRunner {
            replies: vec![(
                "pacman -Qqo",
                true,
                "ryzen-power-manager\nwarning: database is old",
            )],
            ..Default::default()
        };
        uninstall(&p, Path::new(EXE), &mut r).unwrap();
        assert!(
            r.calls
                .contains(&"pacman -Rn --noconfirm ryzen-power-manager".into())
        );
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn uninstall_refuses_an_odd_owner_name() {
        let p = installed("un-owner-odd");
        let mut r = FakeRunner {
            replies: vec![("pacman -Qqo", true, "warning: odd output here")],
            ..Default::default()
        };
        assert!(uninstall(&p, Path::new(EXE), &mut r).is_err());
        assert!(!r.calls.iter().any(|c| c.starts_with("pacman -Rn")));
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
            replies: [
                no_owner(),
                vec![
                    ("systemctl disable", false, "Unit tdpd.service not loaded."),
                    ("groupdel", false, "groupdel: group 'tdp' does not exist"),
                ],
            ]
            .concat(),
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
                .replace("$CONFIG", "/etc/ryzen-power-manager/config.toml")
                .replace("$POLICY", "io.github.iceyio.ryzen-power-manager.policy");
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

    #[test]
    fn system_runner_includes_sbin_in_path() {
        let (ok, out) = SystemRunner
            .run("sh", &["-c", "printf %s \"$PATH\""])
            .unwrap();
        assert!(ok);
        assert!(out.contains(":/usr/sbin:/sbin"), "{out}");
    }
}
