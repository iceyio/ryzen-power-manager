# ryzen-tdp-manager

[![CI](https://github.com/isaiah76/ryzen-tdp-manager/actions/workflows/ci.yml/badge.svg)](https://github.com/isaiah76/ryzen-tdp-manager/actions/workflows/ci.yml)

A TDP (power limit) manager for AMD Ryzen mobile APUs on Linux. It wraps
[`ryzenadj`](https://github.com/FlyGoat/RyzenAdj) with:

- **`tdpd`**, a root daemon that applies named profiles and **reapplies them**
  after resume, AC plug/unplug, and on a timer (some firmware silently resets
  the limits).
- **`tdpctl`**, a command-line client.
- **`tdp-tray`**, a system tray icon for switching profiles.

Every profile is validated against a per-CPU-class envelope before anything
reaches `ryzenadj`, and unprivileged users can only pick profiles from the
root-owned config, never send raw wattages.

> [!WARNING]
> **Use at your own risk.** Changing power limits can cause instability,
> higher temperatures and reduced battery life, and may void your warranty.
> This project is not affiliated with or endorsed by AMD. The envelopes below
> are conservative project defaults, **not AMD specifications**.

## Install

### Arch Linux

You need [`ryzenadj`](https://aur.archlinux.org/packages/ryzenadj) from the
AUR first (for example `yay -S ryzenadj`). Then download the installer, read
it, and run it as your normal user:

```sh
curl -fLO https://github.com/isaiah76/ryzen-tdp-manager/releases/latest/download/install.sh
less install.sh
bash install.sh
```

It installs the prebuilt package from the latest
[release](https://github.com/isaiah76/ryzen-tdp-manager/releases) with
`pacman`, adds you to the `tdp` group, checks that `ryzenadj` can reach the
SMU (and offers to add `iomem=relaxed` to GRUB if not), and starts `tdpd`.
Log out and back in afterwards so the group applies, then run `tdpctl status`.

To build the package yourself instead: `cd packaging && makepkg -si`.

Uninstall:

```sh
sudo systemctl disable --now tdpd.service
sudo pacman -R ryzen-tdp-manager
```

### Other distributions

Requires Rust (stable) and `ryzenadj` in `PATH`.

```sh
cargo build --release
sudo install -Dm755 target/release/{tdpd,tdpctl,tdp-tray} -t /usr/bin/
sudo install -Dm644 packaging/tdpd.service /usr/lib/systemd/system/tdpd.service
sudo install -Dm644 packaging/tdp.sysusers /usr/lib/sysusers.d/ryzen-tdp-manager.conf
sudo install -Dm644 packaging/config.toml /etc/ryzen-tdp-manager/config.toml
sudo install -Dm644 packaging/tdp-tray.desktop /etc/xdg/autostart/tdp-tray.desktop
sudo systemd-sysusers
sudo systemctl daemon-reload
tdpctl detect && tdpctl check-config  # is this CPU and config supported?
sudo usermod -aG tdp "$USER"          # then log out and back in
sudo systemctl enable --now tdpd.service
```

If `tdpctl status` reports that applying or `--info` failed, see
[Troubleshooting](#troubleshooting).

## Usage

```sh
tdpctl status              # mode, active profile, last apply, live values
tdpctl list                # configured profiles (* = active)
tdpctl set performance     # pin a profile (manual mode)
tdpctl auto                # back to AC/battery switching
tdpctl reapply             # apply the active profile again now
tdpctl reload              # re-read the config (rejected if invalid)
tdpctl detect              # CPU class and envelope (no daemon needed)
tdpctl check-config [PATH] # validate a config (no daemon needed)
```

Add `--json` to any command for machine-readable output.

**Modes.** In `auto` mode the daemon uses `ac_profile` on AC and
`battery_profile` on battery. `tdpctl set` switches to `manual` mode and pins
that profile until `tdpctl auto`. The mode survives restarts
(`/var/lib/ryzen-tdp-manager/state.json`).

**Tray.** `tdp-tray` starts with your desktop session (XDG autostart). It
shows the active profile, a radio list of profiles, an "Auto (AC/battery)"
checkmark and Quit. If the daemon is not running, or you are not in the `tdp`
group, it says so instead of failing. It needs a StatusNotifierItem host:
KDE Plasma has one built in; GNOME needs the AppIndicator extension;
Waybar and similar bars need their tray module enabled. Window managers and
Wayland compositors that ignore XDG autostart (Sway, Hyprland, i3, MangoWC
and others) need `tdp-tray` added to their own startup, for example
`exec-once = tdp-tray` in Hyprland or `exec tdp-tray` in Sway.

## Configuration

`/etc/ryzen-tdp-manager/config.toml` (root-owned). After editing, run
`tdpctl check-config` then `tdpctl reload`.

```toml
[daemon]
reapply_interval_secs = 60   # minimum 30
ac_profile = "balanced"
battery_profile = "silent"
default_mode = "auto"        # or "manual"; used only when no state is saved

[advanced]
allow_soc_limits = false     # enables per-profile soc_* limits
force = false                # allow desktop/unknown CPUs

[envelope]                   # optional overrides of the class envelope
stapm_max_w = 28

[profiles.balanced]
stapm_w = 15                 # sustained power (STAPM)
slow_w = 15                  # slow PPT (averaged)
fast_w = 20                  # fast PPT (burst)
temp_c = 90                  # temperature target (Tctl)
# vrm_current_a = 60         # optional VDD TDC limit
# vrm_max_current_a = 70     # optional VDD EDC limit
# soc_current_a = 12         # optional SoC TDC, needs allow_soc_limits
# soc_max_current_a = 15     # optional SoC EDC, needs allow_soc_limits
```

| Key | Meaning |
| --- | --- |
| `reapply_interval_secs` | Periodic reapply. Minimum 30 s: very frequent reapplies have been reported to crash some machines. |
| `ac_profile`, `battery_profile` | Profiles used in auto mode. Must exist. |
| `default_mode` | `auto` or `manual` (pins `ac_profile`). Only used before any state is saved. |
| `allow_soc_limits` | SoC rail limits are sent only when this is `true` **and** the profile sets them. CPU core limits are never copied to the SoC rail. |
| `force` | Run on desktop or unrecognised CPUs, using the U-class envelope unless overridden. |
| `[envelope]` | Override any of `stapm_min_w`, `stapm_max_w`, `fast_max_w`, `temp_min_c`, `temp_max_c`, `current_max_a`, `soc_current_max_a`. |
| `stapm_w`, `slow_w`, `fast_w` | Watts. Must satisfy `stapm_w ≤ slow_w ≤ fast_w`, STAPM within the envelope, fast PPT up to the envelope maximum. |
| `temp_c` | °C, within the envelope (hard ceiling 105 °C). |
| `vrm_current_a`, `vrm_max_current_a` | Amps, optional. Only sent when set. |

Validation errors name the profile, field and allowed range, for example:

```
profile 'turbo': stapm_w: 40 W is outside the allowed range 6–25 W
```

### Default profiles (U class, e.g. Ryzen 5 3500U)

| Profile | STAPM / slow / fast | Temp | Notes |
| --- | --- | --- | --- |
| `silent` | 8 / 8 / 10 W | 80 °C | Below stock: quiet, longer battery |
| `balanced` | 15 / 15 / 20 W | 90 °C | Stock-like for a 15 W chip |
| `performance` | 20 / 22 / 25 W | 90 °C | Above stock |
| `turbo` | 25 / 25 / 30 W | 90 °C | Well above stock; watch temperatures |

### CPU classes and envelopes

The class comes from the `model name` in `/proc/cpuinfo`. Desktop and
unrecognised CPUs are refused unless `force = true`.

| Class | Matches | STAPM | Fast PPT max | Temp | VDD / SoC current max |
| --- | --- | --- | --- | --- | --- |
| U | `…U`, `…C`, other `Ryzen AI` | 6–25 W | 30 W | 60–95 °C | 70 / 20 A |
| H | `…H`, `…HS`, `Ryzen AI Max` | 6–45 W | 54 W | 60–95 °C | 120 / 30 A |
| HX | `…HX`, `Ryzen AI 9 HX …` | 6–55 W | 75 W | 60–95 °C | 160 / 40 A |

These are conservative project defaults, not AMD specifications. Override
them in `[envelope]` if you know your machine.

## Architecture

```mermaid
flowchart LR
    tray[tdp-tray] -- NDJSON --> sock
    ctl[tdpctl] -- NDJSON --> sock
    sock[/"/run/ryzen-tdp-manager/tdpd.sock<br/>0660 root:tdp"/] --> d
    subgraph d[tdpd, root]
        loop[event loop, 2 s tick]
    end
    cfg[(config.toml<br/>root-owned)] --> d
    d <--> state[(state.json)]
    ps[/"/sys/class/power_supply"/] --> loop
    clk[BOOTTIME − MONOTONIC<br/>resume detection] --> loop
    d -- argv, no shell --> ra[ryzenadj] --> smu[SMU]
```

| Crate | Role |
| --- | --- |
| `crates/tdp-core` | CPU detection, envelopes, config and validation, `ryzenadj` argv builder and `--info` parser, `Backend` trait, IPC types, AC and resume helpers. Validation is pure and unit-tested. |
| `crates/tdpd` | Daemon: socket server, event loop, state persistence. |
| `crates/tdpctl` | CLI client. |
| `crates/tdp-tray` | StatusNotifierItem tray (`ksni`). |

The daemon reapplies the active profile when the AC state changes, after a
resume (detected as a jump in `CLOCK_BOOTTIME − CLOCK_MONOTONIC`) and once
more 10 s later, and every `reapply_interval_secs`.

**AC detection.** A charger is any supply in `/sys/class/power_supply` of
type `Mains` (barrel) or `USB` (USB-C PD). Peripheral supplies
(`scope=Device`) are ignored. Without any charger entry, the system battery's
`status` decides (`Discharging` means battery).

Each `ryzenadj` call is killed after 10 s and reported as a failed apply.
Client commands (`set`, `auto`, `reapply`, `reload`) run `ryzenadj` at most
once every 2 s; a quicker one is applied on the next tick, and `tdpctl status`
shows it as pending.

**Protocol.** One JSON request per line on the socket, one JSON reply line
back: `{"cmd":"status"}`, `{"cmd":"list"}`, `{"cmd":"set","profile":"turbo"}`,
`{"cmd":"auto"}`, `{"cmd":"reapply"}`, `{"cmd":"reload"}`. Live
`ryzenadj --info` values are only included with `{"cmd":"status","info":true}`
(as `tdpctl status` sends), and the daemon reuses them for 5 s, so polling
clients such as the tray never make it run `ryzenadj` as root.

## Troubleshooting

**`ryzenadj --info unavailable` / applying fails.** `ryzenadj` needs access to
the SMU, either through the `ryzen_smu` kernel module or through `/dev/mem`,
which needs the `iomem=relaxed` kernel parameter. Install and load
`ryzen_smu` (AUR: `ryzen_smu-dkms-git`), or add `iomem=relaxed` to your
kernel command line. With Secure Boot, kernel lockdown blocks `/dev/mem`, so
use `ryzen_smu`. Some platforms do not expose a power table at all: limits
may still apply while `--info` stays unavailable.

**Limits keep resetting.** Some firmware and embedded controllers reset the
limits periodically or on power events. The daemon reapplies on AC changes,
on resume and again 10 s after it, and every `reapply_interval_secs`; lower
the interval (minimum 30 s)
if your firmware resets faster. Check `journalctl -u tdpd` for apply errors.

**`daemon not running`.** `sudo systemctl enable --now tdpd.service`, then
`journalctl -u tdpd` if it exits. A config that fails validation stops the
daemon from starting: run `tdpctl check-config`.

**`permission denied` on the socket.** Add yourself to the `tdp` group and
log in again: `sudo usermod -aG tdp "$USER"`.

**`desktop CPUs are not supported` / `unknown`.** Your CPU was not recognised
as a mobile Ryzen. Check `tdpctl detect`. Set `force = true` under
`[advanced]` only if you know what you are doing.

## Development

```sh
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build && tests/smoke.sh   # end-to-end with a fake ryzenadj
tests/install-grub.sh           # install.sh's GRUB edit
```

Releases: bump the version in `Cargo.toml` and `packaging/PKGBUILD`, date the
CHANGELOG entry, and push a `vX.Y.Z` tag. The release workflow builds the
package in an Arch container and attaches it and `install.sh` to a GitHub
release.

Run the daemon unprivileged against the fake `ryzenadj`:

```sh
mkdir -p /tmp/tdp
FAKE_RYZENADJ_LOG=/tmp/tdp/calls.log target/debug/tdpd --foreground \
  --config packaging/config.toml --socket /tmp/tdp/tdpd.sock \
  --state-dir /tmp/tdp --ryzenadj tests/fake-ryzenadj
target/debug/tdpctl --socket /tmp/tdp/tdpd.sock status
```

`--dry-run` logs the `ryzenadj` commands instead of running them.

The original Bash script this project replaces is kept in
[`legacy/`](legacy/tdp-control.sh) for reference.

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT), at your option.
