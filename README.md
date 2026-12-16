<div align="center">

# ryzen-power-manager

**Power, thermal and CPU tuning for AMD Ryzen mobile APUs on Linux.**

[![CI](https://img.shields.io/github/actions/workflow/status/isaiah76/ryzen-power-manager/ci.yml?branch=main&style=flat-square&label=CI)](https://github.com/isaiah76/ryzen-power-manager/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/isaiah76/ryzen-power-manager?style=flat-square&label=release)](https://github.com/isaiah76/ryzen-power-manager/releases/latest)
[![Rust](https://img.shields.io/badge/rust-1.85%2B-orange?style=flat-square&logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![Linux](https://img.shields.io/badge/platform-Linux-blue?style=flat-square&logo=linux&logoColor=white)](https://github.com/isaiah76/ryzen-power-manager)
[![License](https://img.shields.io/badge/license-MIT%20%2F%20Apache--2.0-lightgrey?style=flat-square)](LICENSE-MIT)

<br />

[![Install](https://img.shields.io/badge/Install-Latest%20Release-2ea44f?style=for-the-badge&logo=github&logoColor=white)](https://github.com/isaiah76/ryzen-power-manager/releases/latest)

</div>

---

A small daemon that tunes AMD Ryzen laptop chips on Linux. Each profile sets power and temperature limits through `ryzenadj`, and can also set graphics clocks, undervolt, CPU governor, boost, energy preference, power mode and the highest CPU clock. You pick a profile from the GUI, the tray or the CLI, and it gets applied again after sleep, when you plug in or unplug the charger, and when the firmware resets the limits on its own. Each profile is checked against what your CPU class can safely take, and settings that another power tool such as TLP manages are left alone.

## Install

```sh
curl -fsSL https://github.com/isaiah76/ryzen-power-manager/releases/latest/download/install.sh | bash
```

> **Note:** `ryzenadj` needs access to the SMU. Without Secure Boot, the installer can add the `iomem=relaxed` kernel parameter for you. With Secure Boot on, that parameter is blocked, so install the [`ryzen_smu`](https://github.com/amkillam/ryzen_smu) kernel module instead.

<details>
<summary>Build from source or uninstall</summary>

**Arch PKGBUILD:** `cd packaging && makepkg -si`

**Static tarball from source** (needs the `x86_64-unknown-linux-musl` Rust target): `packaging/make-tarball.sh`, then `bash install.sh dist/ryzen-power-manager-x86_64-linux.tar.gz`. That tarball leaves out `tdp-gui`. To include it, build with `packaging/make-gui-tarball.sh` instead (`tdp-gui` needs Rust 1.88 or newer; everything else builds with 1.85).

**Uninstall:** `sudo tdpctl uninstall`, or **Uninstall** under Settings in `tdp-gui`. Either one stops the service and removes the programs, the config, the saved state and the `tdp` group. On Arch it removes the pacman package.

</details>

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
sudo tdpctl repair         # restart or enable the service, fix a broken config, add you to the tdp group,
                           # and offer to set up power limits (asks first; --yes skips that)
sudo tdpctl restart        # restart the service
sudo tdpctl uninstall      # remove everything (asks first; --yes skips that)
```

The tray starts at login through the `tdp-tray.service` user unit, on desktops that start `graphical-session.target` (GNOME, KDE, and compositors run through uwsm or a session that starts that target). Turn it off for your account with Start at login in the GUI's Settings. Otherwise start `tdp-tray` from your compositor config (`exec-once = tdp-tray` on Hyprland).

## Configuration

The config lives at `/etc/ryzen-power-manager/config.toml`. Edit it as root, then run `tdpctl check-config && tdpctl reload`.

```toml
[daemon]
reapply_interval_secs = 60   # minimum 30
ac_profile = "balanced"
battery_profile = "silent"
default_mode = "auto"        # or "manual"; used only when no state is saved
low_battery_percent = 20     # set both or neither
low_battery_profile = "eco"

[advanced]
allow_soc_limits = false     # enables per-profile soc_* limits
allow_undervolt = false      # enables per-profile undervolt
force = false                # allow desktop/unknown CPUs

[envelope]                   # optional overrides of the class envelope
stapm_max_w = 28
# undervolt_min = -30        # deepest undervolt allowed (-50 to 0)

[profiles.balanced]
stapm_w = 15                 # sustained power (STAPM)
slow_w = 15                  # slow PPT (averaged)
fast_w = 20                  # fast PPT (burst)
temp_c = 90                  # temperature target (Tctl)
# vrm_current_a = 60         # optional VDD TDC limit
# vrm_max_current_a = 70     # optional VDD EDC limit
# soc_current_a = 12         # optional SoC TDC, needs allow_soc_limits
# soc_max_current_a = 15     # optional SoC EDC, needs allow_soc_limits
# power_mode = "balanced"    # platform profile
# energy_pref = "balance_performance"
# governor = "schedutil"
# boost = true
# max_clock_mhz = 3700
# undervolt = -10            # needs allow_undervolt
# gfx_min_mhz = 400
# gfx_max_mhz = 1100
# skin_temp_c = 45
# apu_power_w = 25
```

| Key                                          | Meaning                                                                                                                                                                       |
| -------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `reapply_interval_secs`                      | How often the power limits are reapplied (minimum 30 s). CPU settings are set when the profile changes, on charger changes, after sleep and on `tdpctl reapply`, so a power mode hotkey keeps working until then. |
| `ac_profile`, `battery_profile`              | Profiles used in `auto` mode; both must exist.                                                                                                                                |
| `low_battery_percent`, `low_battery_profile` | Optional, set both or neither. In `auto` mode on battery, at or below this charge (1–95 %) the low-battery profile is used until the charge is 5 points higher or AC returns. |
| `default_mode`                               | `auto` or `manual` (pins `ac_profile`), used only before state is saved.                                                                                                      |
| `allow_soc_limits`                           | Enables per-profile `soc_*` rail limits; CPU core limits are never copied to the SoC rail.                                                                                    |
| `force`                                      | Allows desktop or unrecognised CPUs using the U-class envelope unless overridden.                                                                                             |
| `[envelope]`                                 | Overrides any of `stapm_min_w`, `stapm_max_w`, `fast_max_w`, `temp_min_c`, `temp_max_c`, `current_max_a`, `soc_current_max_a`.                                                |
| `stapm_w`, `slow_w`, `fast_w`                | Whole-number watts satisfying `stapm_w ≤ slow_w ≤ fast_w` within the active envelope.                                                                                         |
| `temp_c`                                     | Whole-number °C within the envelope (hard ceiling 105 °C).                                                                                                                    |
| `vrm_current_a`, `vrm_max_current_a`         | Optional VDD current limits in amps; only sent when set.                                                                                                                      |
| `power_mode`                                 | ACPI platform profile, one of `/sys/firmware/acpi/platform_profile_choices`.                                                                                                  |
| `energy_pref`                                | Energy preference on `amd-pstate`, one of `energy_performance_available_preferences`. Not applied while the governor is `performance`.                                       |
| `governor`                                   | CPU governor, one of `scaling_available_governors`.                                                                                                                           |
| `boost`                                      | CPU boost on (`true`) or off (`false`).                                                                                                                                       |
| `max_clock_mhz`                              | Highest CPU clock in MHz, kept within what the chip allows.                                                                                                                   |
| `undervolt`                                  | All-core Curve Optimizer offset, `undervolt_min` to 0. Needs `allow_undervolt`. When you turn it off, the next apply sets 0 once.                                             |
| `gfx_min_mhz`, `gfx_max_mhz`                 | Lowest and highest graphics clock in MHz (200–3000).                                                                                                                          |
| `skin_temp_c`                                | Surface temperature limit in °C (35 up to the temperature ceiling).                                                                                                           |
| `apu_power_w`                                | APU power limit in watts, on laptops with an AMD graphics card.                                                                                                               |
| `allow_undervolt`, `undervolt_min`           | `allow_undervolt` turns the `undervolt` key on. `undervolt_min` in `[envelope]` sets how deep it may go (default -30, never below -50). Too much undervolt makes the system unstable. |
