//! The checks behind the GUI's Repair dialog and `tdpctl repair`.
//!
//! [`evaluate`] is pure: callers gather [`Facts`] (as the user in the GUI,
//! as root in tdpctl) and get one state per check.

use crate::access::PowerAccess;
use crate::config::Config;
use crate::cpu::CpuClass;
use crate::envelope::Envelope;
use crate::validate::validate_for_cpu;
use std::path::{Path, PathBuf};

/// The group whose members may use tdpd's socket.
pub const TDP_GROUP: &str = "tdp";

/// In display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    CpuSupported,
    ConfigLoads,
    ServiceRunning,
    ServiceEnabled,
    InTdpGroup,
    RyzenadjInstalled,
    /// Not set up for power limits; `tdpctl repair` adds `iomem=relaxed`.
    PowerAccess,
    SecureBoot,
    /// Not set up, and no boot loader tool to do it with.
    BootLoader,
    PowerTable,
}

impl Check {
    /// Whether `tdpctl repair` can fix it.
    pub fn fixable(self) -> bool {
        matches!(
            self,
            Self::ConfigLoads
                | Self::ServiceRunning
                | Self::ServiceEnabled
                | Self::InTdpGroup
                | Self::PowerAccess
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Ok,
    Problem,
    /// Cannot be checked until another problem is fixed.
    Skipped,
    /// In the group, but this login session started before that.
    NeedsRelogin,
    /// Fixed, but the machine has to restart first.
    NeedsRestart,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Membership {
    Member,
    NeedsRelogin,
    NotMember,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::struct_excessive_bools, reason = "one flag per check")]
pub struct Facts {
    pub cpu_supported: bool,
    pub config_ok: bool,
    pub service_active: bool,
    pub service_enabled: bool,
    pub membership: Membership,
    pub ryzenadj_found: bool,
    /// `None`: the service is down. `Some(None)`: ryzenadj read the power
    /// table. `Some(Some(e))`: it could not.
    pub info_error: Option<Option<String>>,
    /// From the daemon's status; `None` when the service is down.
    pub power_access: Option<PowerAccess>,
    /// Whether the last limits call worked, from the daemon's status; `None`
    /// when the service is down or has not applied yet.
    pub limits_ok: Option<bool>,
    /// grubby, or GRUB with a tool to regenerate its config (see [`boot_tool`]).
    pub boot_tool: bool,
}

pub fn evaluate(f: &Facts) -> Vec<(Check, State)> {
    let ok = |good: bool| if good { State::Ok } else { State::Problem };
    vec![
        (Check::CpuSupported, ok(f.cpu_supported)),
        (
            Check::ConfigLoads,
            if f.cpu_supported {
                ok(f.config_ok)
            } else {
                State::Skipped
            },
        ),
        (Check::ServiceRunning, ok(f.service_active)),
        (Check::ServiceEnabled, ok(f.service_enabled)),
        (
            Check::InTdpGroup,
            match f.membership {
                Membership::Member => State::Ok,
                Membership::NeedsRelogin => State::NeedsRelogin,
                Membership::NotMember => State::Problem,
            },
        ),
        (Check::RyzenadjInstalled, ok(f.ryzenadj_found)),
        match f.power_access {
            Some(PowerAccess::Available) => (Check::PowerAccess, State::Ok),
            // ryzenadj sets limits without /dev/mem on many chips.
            Some(PowerAccess::NotSetUp) if f.limits_ok == Some(true) => {
                (Check::PowerAccess, State::Ok)
            }
            Some(PowerAccess::RestartPending) => (Check::PowerAccess, State::NeedsRestart),
            Some(PowerAccess::SecureBoot) => (Check::SecureBoot, State::Problem),
            Some(PowerAccess::NotSetUp) if f.boot_tool => (Check::PowerAccess, State::Problem),
            Some(PowerAccess::NotSetUp) => (Check::BootLoader, State::Problem),
            None => (Check::PowerAccess, State::Skipped),
        },
        (
            Check::PowerTable,
            match &f.info_error {
                Some(e) if f.ryzenadj_found && limits_work(f) => ok(e.is_none()),
                _ => State::Skipped,
            },
        ),
    ]
}

/// Access is there, or the limits apply without it.
fn limits_work(f: &Facts) -> bool {
    match f.power_access {
        Some(PowerAccess::Available) => true,
        Some(PowerAccess::NotSetUp) => f.limits_ok == Some(true),
        _ => false,
    }
}

/// The problems `tdpctl repair` can fix, in check order.
pub fn problems(results: &[(Check, State)]) -> Vec<Check> {
    results
        .iter()
        .filter(|(c, s)| *s == State::Problem && c.fixable())
        .map(|(c, _)| *c)
        .collect()
}

/// A built-in envelope exists for the class, or the config forces one.
pub fn cpu_supported(class: CpuClass, cfg: Option<&Config>) -> bool {
    Envelope::for_class(class).is_some() || cfg.is_some_and(|c| c.advanced.force)
}

/// The config at `path` loads and validates the way tdpd needs at startup.
pub fn config_ok(path: &Path, class: CpuClass) -> bool {
    Config::load(path).is_ok_and(|c| validate_for_cpu(&c, class).is_ok())
}

/// The `/etc/group` line for `group`, split into its fields.
fn group_line<'a>(etc_group: &'a str, group: &str) -> Option<Vec<&'a str>> {
    etc_group
        .lines()
        .map(|l| l.split(':').collect::<Vec<_>>())
        .find(|f| f.len() >= 4 && f[0] == group)
}

pub fn group_members(etc_group: &str, group: &str) -> Vec<String> {
    group_line(etc_group, group).map_or_else(Vec::new, |f| {
        f[3].split(',')
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(String::from)
            .collect()
    })
}

pub fn group_gid(etc_group: &str, group: &str) -> Option<u32> {
    group_line(etc_group, group)?[2].parse().ok()
}

/// The supplementary groups on the `Groups:` line of `/proc/self/status`.
pub fn session_gids(proc_status: &str) -> Vec<u32> {
    proc_status
        .lines()
        .find_map(|l| l.strip_prefix("Groups:"))
        .map_or_else(Vec::new, |g| {
            g.split_whitespace()
                .filter_map(|n| n.parse().ok())
                .collect()
        })
}

/// The name of the user with `uid`, through NSS, so LDAP and systemd-homed
/// users are found too.
pub fn user_name(uid: u32) -> Option<String> {
    // SAFETY: `pw` and `buf` outlive the call; `out` is null or points at `pw`.
    let mut pw: libc::passwd = unsafe { std::mem::zeroed() };
    let mut buf = vec![0 as libc::c_char; 16 * 1024];
    let mut out = std::ptr::null_mut();
    let rc =
        unsafe { libc::getpwuid_r(uid, &raw mut pw, buf.as_mut_ptr(), buf.len(), &raw mut out) };
    if rc != 0 || out.is_null() {
        return None;
    }
    // SAFETY: on success `pw_name` is a NUL-terminated string inside `buf`.
    let name = unsafe { std::ffi::CStr::from_ptr(pw.pw_name) };
    name.to_str().ok().map(str::to_owned)
}

/// The user running this program.
pub fn current_user() -> Option<String> {
    // SAFETY: getuid cannot fail.
    user_name(unsafe { libc::getuid() })
}

/// The session's groups decide first: they also cover membership granted
/// outside `/etc/group` (LDAP) and an unset `$USER`.
pub fn membership(etc_group: &str, user: &str, session: &[u32]) -> Membership {
    if group_gid(etc_group, TDP_GROUP).is_some_and(|gid| session.contains(&gid)) {
        return Membership::Member;
    }
    if group_members(etc_group, TDP_GROUP)
        .iter()
        .any(|m| m == user)
    {
        Membership::NeedsRelogin
    } else {
        Membership::NotMember
    }
}

/// Directories added to a caller's `PATH`: systemd gives tdpd the first two
/// even when the caller's `PATH` lacks them, and GRUB's tools may be in sbin.
const SYSTEM_DIRS: [&str; 4] = ["/usr/local/bin", "/usr/bin", "/usr/sbin", "/sbin"];

/// `path_var` with the system directories added.
pub fn with_system_dirs(path_var: &str) -> String {
    format!("{path_var}:{}", SYSTEM_DIRS.join(":"))
}

/// Finds `name` in the directories of `path_var`, and nowhere else.
pub fn find_in_dirs(name: &str, path_var: &str) -> Option<PathBuf> {
    path_var
        .split(':')
        .filter(|d| !d.is_empty())
        .map(|d| Path::new(d).join(name))
        .find(|p| p.is_file())
}

/// Finds `name` in the `PATH` value, then in the system directories.
pub fn find_in_path(name: &str, path_var: &str) -> Option<PathBuf> {
    find_in_dirs(name, &with_system_dirs(path_var))
}

/// Whether `root` is NixOS, where configuration.nix owns the service, the
/// groups and the kernel parameters.
pub fn nixos(root: &Path) -> bool {
    root.join("etc/NIXOS").exists()
}

/// Whether `iomem=relaxed` can be added to the boot loader: `grubby`, or
/// `/etc/default/grub` under `root` plus a tool that regenerates GRUB's config.
/// Looks only in `path_var`: callers add [`with_system_dirs`] when they want it.
pub fn boot_tool(root: &Path, path_var: &str) -> bool {
    let has = |n| find_in_dirs(n, path_var).is_some();
    has("grubby")
        || (root.join("etc/default/grub").is_file()
            && ["update-grub", "grub2-mkconfig", "grub-mkconfig"]
                .into_iter()
                .any(has))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, DEFAULT_CONFIG_TOML};
    use crate::cpu::CpuClass;

    fn good() -> Facts {
        Facts {
            cpu_supported: true,
            config_ok: true,
            service_active: true,
            service_enabled: true,
            membership: Membership::Member,
            ryzenadj_found: true,
            info_error: Some(None),
            power_access: Some(PowerAccess::Available),
            limits_ok: Some(true),
            boot_tool: true,
        }
    }

    fn state(r: &[(Check, State)], c: Check) -> State {
        r.iter().find(|(k, _)| *k == c).unwrap().1.clone()
    }

    #[test]
    fn all_good() {
        let r = evaluate(&good());
        assert_eq!(r.len(), 8);
        assert!(r.iter().all(|(_, s)| *s == State::Ok), "{r:?}");
        assert_eq!(problems(&r), []);
    }

    #[test]
    fn unsupported_cpu_skips_config() {
        let r = evaluate(&Facts {
            cpu_supported: false,
            config_ok: false,
            ..good()
        });
        assert_eq!(state(&r, Check::CpuSupported), State::Problem);
        assert_eq!(state(&r, Check::ConfigLoads), State::Skipped);
        assert!(!problems(&r).contains(&Check::ConfigLoads));
    }

    #[test]
    fn power_table_skipped_when_service_down() {
        let r = evaluate(&Facts {
            info_error: None,
            ..good()
        });
        assert_eq!(state(&r, Check::PowerTable), State::Skipped);
        let r = evaluate(&Facts {
            ryzenadj_found: false,
            info_error: Some(Some("spawn failed".into())),
            ..good()
        });
        assert_eq!(state(&r, Check::PowerTable), State::Skipped);
        assert_eq!(state(&r, Check::RyzenadjInstalled), State::Problem);
    }

    #[test]
    fn access_rows() {
        let row = |access, boot_tool| {
            let r = evaluate(&Facts {
                power_access: access,
                boot_tool,
                limits_ok: None,
                ..good()
            });
            let rows: Vec<_> = r
                .iter()
                .filter(|(c, _)| {
                    matches!(
                        c,
                        Check::PowerAccess | Check::SecureBoot | Check::BootLoader
                    )
                })
                .cloned()
                .collect();
            assert_eq!(rows.len(), 1, "{rows:?}");
            (rows[0].clone(), state(&r, Check::PowerTable))
        };
        let a = PowerAccess::Available;
        assert_eq!(row(Some(a), true).0, (Check::PowerAccess, State::Ok));
        assert_eq!(row(Some(a), true).1, State::Ok);
        let restart = row(Some(PowerAccess::RestartPending), true);
        assert_eq!(restart.0, (Check::PowerAccess, State::NeedsRestart));
        assert_eq!(restart.1, State::Skipped);
        let sb = row(Some(PowerAccess::SecureBoot), true);
        assert_eq!(sb.0, (Check::SecureBoot, State::Problem));
        assert_eq!(sb.1, State::Skipped);
        let not = PowerAccess::NotSetUp;
        let fixable = row(Some(not), true);
        assert_eq!(fixable.0, (Check::PowerAccess, State::Problem));
        assert_eq!(fixable.1, State::Skipped);
        assert_eq!(row(Some(not), false).0, (Check::BootLoader, State::Problem));
        assert_eq!(row(None, true).0, (Check::PowerAccess, State::Skipped));
        let r = evaluate(&Facts {
            power_access: Some(not),
            limits_ok: Some(false),
            ..good()
        });
        assert_eq!(problems(&r), [Check::PowerAccess]);
        assert!(!Check::SecureBoot.fixable() && !Check::BootLoader.fixable());
    }

    #[test]
    fn not_set_up_with_working_limits_is_ok() {
        let not = Some(PowerAccess::NotSetUp);
        let r = evaluate(&Facts {
            power_access: not,
            limits_ok: Some(true),
            ..good()
        });
        assert_eq!(state(&r, Check::PowerAccess), State::Ok);
        assert_eq!(state(&r, Check::PowerTable), State::Ok);
        assert_eq!(problems(&r), []);
        let r = evaluate(&Facts {
            power_access: not,
            limits_ok: Some(true),
            info_error: Some(Some("needs /dev/mem".into())),
            ..good()
        });
        assert_eq!(state(&r, Check::PowerTable), State::Problem);
        assert_eq!(problems(&r), [], "nothing to fix");
        for limits_ok in [Some(false), None] {
            let r = evaluate(&Facts {
                power_access: not,
                limits_ok,
                ..good()
            });
            assert_eq!(state(&r, Check::PowerAccess), State::Problem);
            assert_eq!(problems(&r), [Check::PowerAccess]);
            let r = evaluate(&Facts {
                power_access: not,
                limits_ok,
                boot_tool: false,
                ..good()
            });
            assert_eq!(state(&r, Check::BootLoader), State::Problem);
        }
        let r = evaluate(&Facts {
            power_access: Some(PowerAccess::SecureBoot),
            limits_ok: Some(true),
            ..good()
        });
        assert_eq!(state(&r, Check::SecureBoot), State::Problem);
    }

    #[test]
    fn boot_tool_needs_grubby_or_grub_with_a_tool() {
        let dir = std::env::temp_dir().join(format!("tdp-core-boot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(dir.join("etc/default")).unwrap();
        let path = bin.display().to_string();
        std::fs::write(bin.join("grubby"), "").unwrap();
        assert!(boot_tool(&dir, &path));
        std::fs::remove_file(bin.join("grubby")).unwrap();
        std::fs::write(bin.join("update-grub"), "").unwrap();
        assert!(!boot_tool(&dir, &path), "no /etc/default/grub");
        std::fs::write(dir.join("etc/default/grub"), "").unwrap();
        assert!(boot_tool(&dir, &path));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn power_table_problem() {
        let r = evaluate(&Facts {
            info_error: Some(Some("needs ryzen_smu".into())),
            ..good()
        });
        assert_eq!(state(&r, Check::PowerTable), State::Problem);
        assert_eq!(problems(&r), [], "not fixable");
    }

    #[test]
    fn fix_count() {
        let r = evaluate(&Facts {
            service_active: false,
            membership: Membership::NotMember,
            ..good()
        });
        assert_eq!(problems(&r), [Check::ServiceRunning, Check::InTdpGroup]);
        let r = evaluate(&Facts {
            membership: Membership::NeedsRelogin,
            ..good()
        });
        assert_eq!(state(&r, Check::InTdpGroup), State::NeedsRelogin);
        assert_eq!(problems(&r), []);
    }

    #[test]
    fn user_name_looks_up_uid() {
        assert_eq!(user_name(0).as_deref(), Some("root"));
        assert_eq!(user_name(u32::MAX - 1), None);
    }

    #[test]
    fn membership_rules() {
        let g = "wheel:x:998:isaiah\ntdp:x:964:isaiah,bob\n";
        assert_eq!(membership(g, "isaiah", &[998, 964]), Membership::Member);
        assert_eq!(membership(g, "isaiah", &[998]), Membership::NeedsRelogin);
        // In the group through the directory (LDAP) or with $USER unset: the
        // session's groups are what count.
        assert_eq!(membership(g, "carol", &[964]), Membership::Member);
        assert_eq!(membership(g, "", &[964]), Membership::Member);
        assert_eq!(membership(g, "carol", &[998]), Membership::NotMember);
        assert_eq!(group_members(g, "tdp"), ["isaiah", "bob"]);
        assert_eq!(group_gid(g, "tdp"), Some(964));
        assert_eq!(group_members("tdp:x:964:\n", "tdp"), Vec::<String>::new());
        assert_eq!(session_gids("Name:\tx\nGroups:\t998 964 \n"), [998, 964]);
    }

    #[test]
    fn cpu_supported_with_force() {
        assert!(cpu_supported(CpuClass::U, None));
        assert!(!cpu_supported(CpuClass::Unknown, None));
        let forced =
            Config::parse(&DEFAULT_CONFIG_TOML.replace("force = false", "force = true")).unwrap();
        assert!(cpu_supported(CpuClass::Unknown, Some(&forced)));
    }

    #[test]
    fn finds_program_in_path() {
        let dir = std::env::temp_dir().join(format!("tdp-core-path-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ryzenadj"), "").unwrap();
        let path = format!("/nonexistent:{}", dir.display());
        assert_eq!(find_in_path("ryzenadj", &path), Some(dir.join("ryzenadj")));
        assert_eq!(find_in_path("no-such-program-xyz", &path), None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn config_ok_matches_tdpd() {
        let dir = std::env::temp_dir().join(format!("tdp-core-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("config.toml");
        std::fs::write(&p, DEFAULT_CONFIG_TOML).unwrap();
        assert!(config_ok(&p, CpuClass::U));
        assert!(
            !config_ok(&p, CpuClass::Unknown),
            "unsupported without force"
        );
        std::fs::write(&p, "not toml").unwrap();
        assert!(!config_ok(&p, CpuClass::U));
        assert!(!config_ok(&dir.join("missing.toml"), CpuClass::U));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
