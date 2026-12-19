//! Why ryzenadj can or can't reach the power limits, and the GRUB edit that
//! `tdpctl repair` uses to set `iomem=relaxed` (a port of `install.sh`).

use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerAccess {
    Available,
    SecureBoot,
    RestartPending,
    NotSetUp,
}

impl PowerAccess {
    /// Short user-facing label explaining why power limits are unavailable.
    pub fn label(self) -> Option<&'static str> {
        match self {
            Self::Available => None,
            Self::SecureBoot => Some("Blocked by Secure Boot"),
            Self::RestartPending => Some("Restart to enable"),
            Self::NotSetUp => Some("Run Repair to enable"),
        }
    }
}

const GRUB_KEY: &str = "GRUB_CMDLINE_LINUX_DEFAULT=\"";
const PARAM: &str = "iomem=relaxed";

/// Whole-token check on a whitespace-separated kernel command line.
fn has_param(args: &str) -> bool {
    args.split(|c: char| c.is_whitespace() || c == '"')
        .any(|t| t == PARAM)
}

/// The text inside the quotes of a `GRUB_CMDLINE_LINUX_DEFAULT="..."` line,
/// or `None` if the line is another key, commented out or not double-quoted.
fn grub_value(line: &str) -> Option<&str> {
    let rest = line.strip_prefix(GRUB_KEY)?;
    rest.find('"').map(|end| &rest[..end])
}

/// Works out why ryzenadj can or can't reach the power limits, in the order
/// the checks matter. Pure: `detect` supplies the inputs.
pub fn classify(
    smu_driver: bool,
    cmdline: &str,
    lockdown: &str,
    grub_default: &str,
    grubby_args: &str,
) -> PowerAccess {
    classify_with(smu_driver, cmdline, lockdown, grub_default, || {
        grubby_args.to_owned()
    })
}

fn classify_with(
    smu_driver: bool,
    cmdline: &str,
    lockdown: &str,
    grub_default: &str,
    grubby_args: impl FnOnce() -> String,
) -> PowerAccess {
    if smu_driver || has_param(cmdline) {
        return PowerAccess::Available;
    }
    if lockdown.contains("[integrity]") || lockdown.contains("[confidentiality]") {
        return PowerAccess::SecureBoot;
    }
    let in_grub = grub_default.lines().filter_map(grub_value).any(has_param);
    if in_grub {
        return PowerAccess::RestartPending;
    }
    let in_grubby = grubby_args()
        .lines()
        .filter(|l| l.trim_start().starts_with("args="))
        .any(has_param);
    if in_grubby {
        PowerAccess::RestartPending
    } else {
        PowerAccess::NotSetUp
    }
}

/// Reads the inputs under `root` (`/` in production). Runs `grubby
/// --info=ALL` only when `grubby` is on `PATH`.
pub fn detect(root: &Path) -> PowerAccess {
    detect_with(root, grubby_info)
}

/// `grubby --info=ALL` output, or empty when `grubby` is not on `PATH`.
fn grubby_info() -> String {
    let path_var = std::env::var("PATH").unwrap_or_default();
    let Some(grubby) = crate::health::find_in_path("grubby", &path_var) else {
        return String::new();
    };
    let mut cmd = std::process::Command::new(grubby);
    cmd.arg("--info=ALL");
    crate::process::output_with_timeout(&mut cmd, std::time::Duration::from_secs(5))
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

const WHY: &str = "iomem=relaxed is still set; it lets root map more physical memory \
                   through /dev/mem. If nothing else needs it, remove it:";

/// Uninstall leaves `iomem=relaxed` alone: the user may need it for
/// something else. Says how to remove it, or `None` when it is not set.
pub fn iomem_note(cmdline: &str, grub_default: &str, grubby_args: &str) -> Option<String> {
    let in_grubby = grubby_args
        .lines()
        .filter(|l| l.trim_start().starts_with("args="))
        .any(has_param);
    let how = if in_grubby {
        "sudo grubby --update-kernel=ALL --remove-args=iomem=relaxed"
    } else if grub_default.lines().filter_map(grub_value).any(has_param) {
        "delete it from GRUB_CMDLINE_LINUX_DEFAULT in /etc/default/grub, then regenerate GRUB"
    } else if has_param(cmdline) {
        "delete it from your boot loader's kernel command line"
    } else {
        return None;
    };
    Some(format!("{WHY} {how}"))
}

/// [`iomem_note`] for the files under `root` (`/` in production).
pub fn iomem_note_at(root: &Path) -> Option<String> {
    let read = |p: &str| std::fs::read_to_string(root.join(p)).unwrap_or_default();
    if crate::health::nixos(root) {
        return has_param(&read("proc/cmdline")).then(|| {
            format!(
                "{WHY} delete services.ryzen-power-manager.iomemRelaxed (or iomem=relaxed in \
                 boot.kernelParams) from configuration.nix, then run nixos-rebuild switch"
            )
        });
    }
    iomem_note(
        &read("proc/cmdline"),
        &read("etc/default/grub"),
        &grubby_info(),
    )
}

fn detect_with(root: &Path, grubby: impl FnOnce() -> String) -> PowerAccess {
    let read = |p: &str| std::fs::read_to_string(root.join(p)).unwrap_or_default();
    classify_with(
        root.join("sys/kernel/ryzen_smu_drv").exists(),
        &read("proc/cmdline"),
        &read("sys/kernel/security/lockdown"),
        &read("etc/default/grub"),
        grubby,
    )
}

/// Adds `iomem=relaxed` to every double-quoted `GRUB_CMDLINE_LINUX_DEFAULT`
/// line of `/etc/default/grub`'s text, like the installer's
/// `add_iomem_param`. Returns the text unchanged if any such line already
/// has it, and `Err` if there is no such line. Everything else, including
/// line endings and a missing final newline, is left byte for byte.
pub fn add_iomem_param(grub_default: &str) -> Result<String, &'static str> {
    let values: Vec<&str> = grub_default.lines().filter_map(grub_value).collect();
    if values.is_empty() {
        return Err("GRUB_CMDLINE_LINUX_DEFAULT is missing or not double-quoted");
    }
    if values.iter().any(|v| has_param(v)) {
        return Ok(grub_default.to_string());
    }
    let mut out = String::with_capacity(grub_default.len() + PARAM.len() + 1);
    for line in grub_default.split_inclusive('\n') {
        match grub_value(line) {
            Some(v) => {
                let at = GRUB_KEY.len() + v.len();
                out.push_str(&line[..at]);
                if !v.is_empty() {
                    out.push(' ');
                }
                out.push_str(PARAM);
                out.push_str(&line[at..]);
            }
            None => out.push_str(line),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRUB: &str = "# comment\nGRUB_TIMEOUT=5\nGRUB_CMDLINE_LINUX_DEFAULT=\"quiet splash\"\nGRUB_CMDLINE_LINUX=\"\"\n";

    #[test]
    fn classify_order() {
        let none = "[none] integrity confidentiality";
        let lock = "none [integrity] confidentiality";
        let c = |smu, cmd, lk, grub, grubby| classify(smu, cmd, lk, grub, grubby);
        assert_eq!(c(true, "", lock, "", ""), PowerAccess::Available);
        assert_eq!(
            c(false, "quiet iomem=relaxed", lock, "", ""),
            PowerAccess::Available
        );
        assert_eq!(c(false, "quiet", lock, "", ""), PowerAccess::SecureBoot);
        assert_eq!(
            c(false, "quiet", "none integrity [confidentiality]", "", ""),
            PowerAccess::SecureBoot
        );
        let grub = "GRUB_CMDLINE_LINUX_DEFAULT=\"quiet iomem=relaxed\"\n";
        assert_eq!(
            c(false, "quiet", none, grub, ""),
            PowerAccess::RestartPending
        );
        let grubby = "index=0\nargs=\"ro quiet iomem=relaxed\"\n";
        assert_eq!(
            c(false, "quiet", none, GRUB, grubby),
            PowerAccess::RestartPending
        );
        assert_eq!(c(false, "quiet", none, GRUB, ""), PowerAccess::NotSetUp);
        assert_eq!(c(false, "", "", "", ""), PowerAccess::NotSetUp);
        // Whole tokens only, and only inside the quotes of the right line.
        let near = "GRUB_CMDLINE_LINUX_DEFAULT=\"iomem=relaxedx\"\n";
        assert_eq!(
            c(
                false,
                "iomem=relaxedx",
                none,
                near,
                "args=\"iomem=relaxedx\""
            ),
            PowerAccess::NotSetUp
        );
        let other = "GRUB_CMDLINE_LINUX=\"iomem=relaxed\"\n# GRUB_CMDLINE_LINUX_DEFAULT=\"iomem=relaxed\"\n";
        assert_eq!(
            c(false, "", none, other, "title iomem=relaxed"),
            PowerAccess::NotSetUp
        );
    }

    #[test]
    fn serde_snake_case() {
        let s = serde_json::to_string(&PowerAccess::RestartPending).unwrap();
        assert_eq!(s, "\"restart_pending\"");
    }

    #[test]
    fn add_iomem_param_cases() {
        let add = add_iomem_param;
        assert_eq!(
            add("GRUB_CMDLINE_LINUX_DEFAULT=\"\"\n").unwrap(),
            "GRUB_CMDLINE_LINUX_DEFAULT=\"iomem=relaxed\"\n"
        );
        assert_eq!(
            add(GRUB).unwrap(),
            "# comment\nGRUB_TIMEOUT=5\nGRUB_CMDLINE_LINUX_DEFAULT=\"quiet splash iomem=relaxed\"\nGRUB_CMDLINE_LINUX=\"\"\n"
        );
        for done in [
            "GRUB_CMDLINE_LINUX_DEFAULT=\"iomem=relaxed\"\n",
            "GRUB_CMDLINE_LINUX_DEFAULT=\"quiet iomem=relaxed splash\"\n",
            "GRUB_CMDLINE_LINUX_DEFAULT=\"quiet iomem=relaxed\"",
        ] {
            assert_eq!(add(done).unwrap(), done);
        }
        // A lookalike token is not the parameter.
        assert_eq!(
            add("GRUB_CMDLINE_LINUX_DEFAULT=\"iomem=relaxedx\"\n").unwrap(),
            "GRUB_CMDLINE_LINUX_DEFAULT=\"iomem=relaxedx iomem=relaxed\"\n"
        );
        assert!(add("GRUB_TIMEOUT=5\nGRUB_CMDLINE_LINUX=\"\"\n").is_err());
        assert!(add("# GRUB_CMDLINE_LINUX_DEFAULT=\"quiet\"\n").is_err());
        assert!(add("GRUB_CMDLINE_LINUX_DEFAULT=quiet\n").is_err());
        assert!(add("GRUB_CMDLINE_LINUX_DEFAULT='quiet'\n").is_err());
        assert!(add("GRUB_CMDLINE_LINUX_DEFAULT=\"quiet\n").is_err());
        assert!(add("").is_err());
        // Line endings, a trailing comment and a missing final newline survive.
        assert_eq!(
            add("A=1\r\nGRUB_CMDLINE_LINUX_DEFAULT=\"quiet\" # x\r\nB=2").unwrap(),
            "A=1\r\nGRUB_CMDLINE_LINUX_DEFAULT=\"quiet iomem=relaxed\" # x\r\nB=2"
        );
    }

    #[test]
    fn detect_reads_under_root() {
        let root = std::env::temp_dir().join(format!("tdp-core-access-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for d in ["etc/default", "proc", "sys/kernel/security"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        std::fs::write(root.join("proc/cmdline"), "quiet\n").unwrap();
        std::fs::write(root.join("etc/default/grub"), GRUB).unwrap();
        assert_eq!(detect_with(&root, String::new), PowerAccess::NotSetUp);
        std::fs::write(
            root.join("sys/kernel/security/lockdown"),
            "none [integrity] confidentiality\n",
        )
        .unwrap();
        assert_eq!(detect_with(&root, String::new), PowerAccess::SecureBoot);
        std::fs::create_dir_all(root.join("sys/kernel/ryzen_smu_drv")).unwrap();
        assert_eq!(detect_with(&root, String::new), PowerAccess::Available);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn detect_runs_grubby_only_when_needed() {
        let root =
            std::env::temp_dir().join(format!("tdp-core-access-lazy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for d in ["etc/default", "proc", "sys/kernel/security"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        let panic_grubby = || -> String { panic!("grubby must not run") };

        // Decided by /etc/default/grub.
        std::fs::write(
            root.join("etc/default/grub"),
            "GRUB_CMDLINE_LINUX_DEFAULT=\"iomem=relaxed\"\n",
        )
        .unwrap();
        assert_eq!(
            detect_with(&root, panic_grubby),
            PowerAccess::RestartPending
        );

        // Decided by lockdown.
        std::fs::write(root.join("etc/default/grub"), GRUB).unwrap();
        std::fs::write(
            root.join("sys/kernel/security/lockdown"),
            "none [integrity] confidentiality\n",
        )
        .unwrap();
        assert_eq!(detect_with(&root, panic_grubby), PowerAccess::SecureBoot);

        // Decided by proc/cmdline.
        std::fs::write(root.join("proc/cmdline"), "quiet iomem=relaxed\n").unwrap();
        assert_eq!(detect_with(&root, panic_grubby), PowerAccess::Available);

        // Decided by ryzen_smu_drv.
        std::fs::write(root.join("proc/cmdline"), "quiet\n").unwrap();
        std::fs::write(
            root.join("sys/kernel/security/lockdown"),
            "[none] integrity confidentiality\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("sys/kernel/ryzen_smu_drv")).unwrap();
        assert_eq!(detect_with(&root, panic_grubby), PowerAccess::Available);

        // Only falls back to grubby when nothing else decided.
        std::fs::remove_dir_all(root.join("sys/kernel/ryzen_smu_drv")).unwrap();
        assert_eq!(
            detect_with(&root, || "args=\"ro iomem=relaxed\"\n".into()),
            PowerAccess::RestartPending
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn access_labels_match_variants() {
        assert_eq!(PowerAccess::Available.label(), None);
        assert_eq!(
            PowerAccess::SecureBoot.label(),
            Some("Blocked by Secure Boot")
        );
        assert_eq!(
            PowerAccess::RestartPending.label(),
            Some("Restart to enable")
        );
        assert_eq!(PowerAccess::NotSetUp.label(), Some("Run Repair to enable"));
    }

    #[test]
    fn iomem_note_names_the_tool_that_set_it() {
        let grub = "GRUB_CMDLINE_LINUX_DEFAULT=\"quiet iomem=relaxed\"\n";
        let grubby = "index=0\nargs=\"ro quiet iomem=relaxed\"\n";
        let note = |c, g, b| iomem_note(c, g, b).unwrap_or_default();
        assert!(note("", "", grubby).contains("grubby --update-kernel=ALL --remove-args"));
        assert!(note("", grub, "").contains("/etc/default/grub"));
        assert!(note("ro iomem=relaxed", "", "").contains("kernel command line"));
        assert_eq!(
            iomem_note(
                "ro quiet",
                "#GRUB_CMDLINE_LINUX_DEFAULT=\"iomem=relaxed\"",
                ""
            ),
            None
        );
        assert_eq!(iomem_note("ro iomem=relaxedx", "", "args=\"ro\""), None);
    }

    #[test]
    fn iomem_note_on_nixos_points_at_configuration_nix() {
        let root = std::env::temp_dir().join(format!("tdp-core-nixos-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("proc")).unwrap();
        std::fs::create_dir_all(root.join("etc")).unwrap();
        std::fs::write(root.join("etc/NIXOS"), "").unwrap();
        std::fs::write(root.join("proc/cmdline"), "quiet\n").unwrap();
        assert_eq!(iomem_note_at(&root), None);
        std::fs::write(root.join("proc/cmdline"), "quiet iomem=relaxed\n").unwrap();
        let note = iomem_note_at(&root).unwrap();
        assert!(note.contains("from configuration.nix"), "{note}");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
