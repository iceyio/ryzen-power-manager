<div align="center">

# ryzen-tdp-manager

**Automated TDP and thermal limit manager for AMD Ryzen mobile APUs on Linux.**

[![CI](https://img.shields.io/github/actions/workflow/status/isaiah76/ryzen-tdp-manager/ci.yml?branch=main&style=flat-square&label=CI)](https://github.com/isaiah76/ryzen-tdp-manager/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/isaiah76/ryzen-tdp-manager?style=flat-square&label=release)](https://github.com/isaiah76/ryzen-tdp-manager/releases/latest)
[![Rust](https://img.shields.io/badge/rust-1.85%2B-orange?style=flat-square&logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![Linux](https://img.shields.io/badge/platform-Linux-blue?style=flat-square&logo=linux&logoColor=white)](https://github.com/isaiah76/ryzen-tdp-manager)
[![License](https://img.shields.io/badge/license-MIT%20%2F%20Apache--2.0-lightgrey?style=flat-square)](LICENSE-MIT)

<br />

[![Install](https://img.shields.io/badge/Install-Latest%20Release-2ea44f?style=for-the-badge&logo=github&logoColor=white)](https://github.com/isaiah76/ryzen-tdp-manager/releases/latest)

</div>

---

A small daemon that sets power and temperature limits on AMD Ryzen laptop chips through `ryzenadj`. You pick a profile from the CLI or the tray, and it gets applied again after sleep, when you plug in or unplug the charger, and when the firmware resets the limits on its own. Each profile is checked against what your CPU class can safely take.

## Install

```sh
curl -fsSL https://github.com/isaiah76/ryzen-tdp-manager/releases/latest/download/install.sh | bash
```

> **Note:** `ryzenadj` needs access to the SMU. Without Secure Boot, the installer can add the `iomem=relaxed` kernel parameter for you. With Secure Boot on, that parameter is blocked, so install the [`ryzen_smu`](https://github.com/amkillam/ryzen_smu) kernel module instead.

<details>
<summary>Build from source or uninstall</summary>

**Arch PKGBUILD:** `cd packaging && makepkg -si`

**Static tarball from source** (needs the `x86_64-unknown-linux-musl` Rust target): `packaging/make-tarball.sh`, then `bash install.sh dist/ryzen-tdp-manager-x86_64-linux.tar.gz`. That tarball leaves out `tdp-gui`. To include it, build with `packaging/make-gui-tarball.sh` instead (`tdp-gui` needs Rust 1.88 or newer; everything else builds with 1.85).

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
sudo tdpctl repair         # restart or enable the service, fix a broken config, add you to the tdp group
sudo tdpctl restart        # restart the service
sudo tdpctl uninstall      # remove everything (asks first; --yes skips that)
```

`tdp-gui` does the same from its Settings tab (**Repair**, **Restart**, **View logs**, **Uninstall**, **Re-detect hardware** and **Reset all settings**) and asks for your password through polkit. Its Status tab shows temperature, power usage, CPU clock and CPU usage, and its About tab shows the device, processor and credits.

Hyprland, Sway, i3 and MangoWC don't run XDG autostart, so start `tdp-tray` from your compositor config (`exec-once = tdp-tray` on Hyprland).

## Configuration

The config lives at `/etc/ryzen-tdp-manager/config.toml`. Edit it as root, then run `tdpctl check-config && tdpctl reload`.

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

| Key                                          | Meaning                                                                                                                                                                       |
| -------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `reapply_interval_secs`                      | How often the active profile is reapplied (minimum 30 s).                                                                                                                     |
| `ac_profile`, `battery_profile`              | Profiles used in `auto` mode; both must exist.                                                                                                                                |
| `low_battery_percent`, `low_battery_profile` | Optional, set both or neither. In `auto` mode on battery, at or below this charge (1–95 %) the low-battery profile is used until the charge is 5 points higher or AC returns. |
| `default_mode`                               | `auto` or `manual` (pins `ac_profile`), used only before state is saved.                                                                                                      |
| `allow_soc_limits`                           | Enables per-profile `soc_*` rail limits; CPU core limits are never copied to the SoC rail.                                                                                    |
| `force`                                      | Allows desktop or unrecognised CPUs using the U-class envelope unless overridden.                                                                                             |
| `[envelope]`                                 | Overrides any of `stapm_min_w`, `stapm_max_w`, `fast_max_w`, `temp_min_c`, `temp_max_c`, `current_max_a`, `soc_current_max_a`.                                                |
| `stapm_w`, `slow_w`, `fast_w`                | Whole-number watts satisfying `stapm_w ≤ slow_w ≤ fast_w` within the active envelope.                                                                                         |
| `temp_c`                                     | Whole-number °C within the envelope (hard ceiling 105 °C).                                                                                                                    |
| `vrm_current_a`, `vrm_max_current_a`         | Optional VDD current limits in amps; only sent when set.                                                                                                                      |

Default profiles, for a U-class chip like the Ryzen 5 3500U:

| Profile       | STAPM / slow / fast | Temp  | Notes                                |
| ------------- | ------------------- | ----- | ------------------------------------ |
| `eco`         | 6 / 6 / 8 W         | 70 °C | Used at 20 % battery and below       |
| `silent`      | 8 / 8 / 10 W        | 80 °C | Quiet, longer battery life           |
| `balanced`    | 15 / 15 / 20 W      | 90 °C | Stock-like for a 15 W chip           |
| `performance` | 20 / 22 / 25 W      | 90 °C | Above stock                          |
| `turbo`       | 25 / 25 / 30 W      | 90 °C | Well above stock; watch temperatures |

The CPU class is read from `/proc/cpuinfo` and sets the allowed range for every profile. Desktop and unknown CPUs need `force = true`.

| Class | Matches                                                                       | STAPM  | Fast PPT max | Temp     | VDD / SoC current max |
| ----- | ----------------------------------------------------------------------------- | ------ | ------------ | -------- | --------------------- |
| U     | `…U`, `…C`, other `Ryzen AI`, `Ryzen Z…` handhelds, Ryzen 200 (`Ryzen 7 260`) | 6–25 W | 30 W         | 60–95 °C | 70 / 20 A             |
| H     | `…H`, `…HS`, `Ryzen AI Max`                                                   | 6–45 W | 54 W         | 60–95 °C | 120 / 30 A            |
| HX    | `…HX`, `Ryzen AI 9 HX …`                                                      | 6–55 W | 75 W         | 60–95 °C | 160 / 40 A            |

Ryzen 200 names have no suffix, so they all get the U envelope, including 35–54 W parts like the Ryzen 7 260. If your laptop is built for more, raise `stapm_max_w` and `fast_max_w` in `[envelope]`.
