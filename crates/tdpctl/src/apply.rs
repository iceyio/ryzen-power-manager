//! `tdpctl apply-config`: writes a config sent by tdp-gui (through pkexec)
//! after checking it, then reloads the daemon.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use tdp_core::apply::{ApplyError, ApplyInput, MAX_APPLY_INPUT_BYTES, check};
use tdp_core::cpu::CpuClass;
use tdp_core::ipc::{Request, Response, call};

/// What happened after the config was written.
#[derive(Debug)]
pub enum Applied {
    Reloaded,
    /// Written, but the daemon could not be asked to reload.
    DaemonDown(String),
    /// Written, but the daemon refused the reload.
    ReloadRejected(String),
}

/// Reads an [`ApplyInput`] from `stdin`, checks it against the file at
/// `config`, writes it and reloads the daemon at `socket`.
pub fn run(
    config: &Path,
    socket: &Path,
    class: CpuClass,
    stdin: impl Read,
) -> Result<Applied, ApplyError> {
    let mut raw = Vec::new();
    stdin
        .take(MAX_APPLY_INPUT_BYTES as u64 + 1)
        .read_to_end(&mut raw)
        .map_err(|e| ApplyError::BadInput(format!("cannot read stdin: {e}")))?;
    if raw.len() > MAX_APPLY_INPUT_BYTES {
        return Err(ApplyError::TooLarge);
    }
    let input: ApplyInput =
        serde_json::from_slice(&raw).map_err(|e| ApplyError::BadInput(e.to_string()))?;
    let current = fs::read_to_string(config)
        .map_err(|e| ApplyError::Parse(format!("cannot read {}: {e}", config.display())))?;
    check(&current, &input, class)?;
    write_atomic(config, &input.config)
        .map_err(|e| ApplyError::BadInput(format!("cannot write {}: {e}", config.display())))?;
    Ok(match call(socket, &Request::Reload) {
        Ok(Response::Error { message }) => Applied::ReloadRejected(message),
        Ok(_) => Applied::Reloaded,
        Err(e) => Applied::DaemonDown(e.to_string()),
    })
}

/// Replaces `path` with `text` so readers see the old or the new file, never
/// a partial one, even after a crash.
pub fn write_atomic(path: &Path, text: &str) -> io::Result<()> {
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
    let res = (|| -> io::Result<()> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufReader;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;
    use tdp_core::apply::{ApplyError, ApplyInput, MAX_APPLY_INPUT_BYTES};
    use tdp_core::config::DEFAULT_CONFIG_TOML;
    use tdp_core::cpu::CpuClass;
    use tdp_core::ipc::{Request, Response, read_message, write_message};

    fn setup(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tdpctl-apply-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("config.toml"), DEFAULT_CONFIG_TOML).unwrap();
        dir
    }

    type ErrCheck = fn(&ApplyError) -> bool;

    fn json(expected: &str, config: &str) -> Vec<u8> {
        serde_json::to_vec(&ApplyInput {
            expected: expected.into(),
            config: config.into(),
        })
        .unwrap()
    }

    #[test]
    fn writes_new_config_and_reports_daemon_down() {
        let dir = setup("write");
        let cfg = dir.join("config.toml");
        let new = DEFAULT_CONFIG_TOML.replace("stapm_w = 20", "stapm_w = 18");
        let got = run(
            &cfg,
            &dir.join("none.sock"),
            CpuClass::U,
            &json(DEFAULT_CONFIG_TOML, &new)[..],
        );
        assert!(matches!(got, Ok(Applied::DaemonDown(_))), "{got:?}");
        assert_eq!(std::fs::read_to_string(&cfg).unwrap(), new);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        let mode = std::fs::metadata(&cfg).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o644);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn refusals_leave_the_file_untouched() {
        let dir = setup("refuse");
        let cfg = dir.join("config.toml");
        let sock = dir.join("none.sock");
        let cur = DEFAULT_CONFIG_TOML;
        let cases: Vec<(Vec<u8>, ErrCheck)> = vec![
            (json("stale", cur), |e| *e == ApplyError::Changed),
            (
                json(cur, &cur.replace("force = false", "force = true")),
                |e| *e == ApplyError::Scope("[advanced]"),
            ),
            (json(cur, &cur.replace("temp_c = 80", "temp_c = 99")), |e| {
                matches!(e, ApplyError::Invalid(_))
            }),
            (b"not json".to_vec(), |e| {
                matches!(e, ApplyError::BadInput(_))
            }),
            (vec![b' '; MAX_APPLY_INPUT_BYTES + 1], |e| {
                *e == ApplyError::TooLarge
            }),
        ];
        for (input, want) in cases {
            let err = run(&cfg, &sock, CpuClass::U, &input[..]).unwrap_err();
            assert!(want(&err), "{err:?}");
            assert_eq!(std::fs::read_to_string(&cfg).unwrap(), cur);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn reload_reply_is_reported() {
        let dir = setup("reload");
        let sock = dir.join("tdpd.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let server = std::thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            let req: Request = read_message(&mut BufReader::new(&s)).unwrap().unwrap();
            assert_eq!(req, Request::Reload);
            write_message(
                &mut &s,
                &Response::Error {
                    message: "nope".into(),
                },
            )
            .unwrap();
        });
        let cur = DEFAULT_CONFIG_TOML;
        let got = run(
            &dir.join("config.toml"),
            &sock,
            CpuClass::U,
            &json(cur, cur)[..],
        );
        server.join().unwrap();
        assert!(matches!(got, Ok(Applied::ReloadRejected(m)) if m == "nope"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
