<div align="center">

<img src="crates/tdp-tray/assets/ryzen-power-manager.png" alt="ryzen-power-manager" width="96" />

# ryzen-power-manager

**Power, thermal and CPU tuning for AMD Ryzen mobile APUs on Linux.**

[![CI](https://img.shields.io/github/actions/workflow/status/iceyio/ryzen-power-manager/ci.yml?branch=main&style=flat-square&label=CI)](https://github.com/iceyio/ryzen-power-manager/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/iceyio/ryzen-power-manager?style=flat-square&label=release)](https://github.com/iceyio/ryzen-power-manager/releases/latest)
[![Rust](https://img.shields.io/badge/rust-1.85%2B-orange?style=flat-square&logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![Linux](https://img.shields.io/badge/platform-Linux-blue?style=flat-square&logo=linux&logoColor=white)](https://github.com/iceyio/ryzen-power-manager)
[![License](https://img.shields.io/badge/license-MIT%20%2F%20Apache--2.0-lightgrey?style=flat-square)](LICENSE-MIT)

<br />

<img src="docs/assets/Ryzen%20Power%20Manager.png?v=2" alt="Ryzen Power Manager" width="800" />

<br />

[![Install](https://img.shields.io/badge/Install-Latest%20Release-2ea44f?style=for-the-badge&logo=github&logoColor=white)](https://github.com/iceyio/ryzen-power-manager/releases/latest)

</div>

---

A desktop app, system tray, CLI, and background daemon for tuning AMD Ryzen laptops on Linux.

- **Live telemetry** - Real-time gauges and 5-minute history graphs for APU power, battery draw, CPU clock and usage, temperature, and integrated graphics load.
- **Per-profile tuning** - Customize sustained and boost power limits, temperature targets, CPU governor, boost, energy preference, platform power mode, clock caps, graphics clocks, and Curve Optimizer undervolting.
- **Automatic switching** - Automatically change profiles between AC, battery, and low battery, and reapply limits after sleep or firmware resets.

## Install

```sh
curl -fsSL https://github.com/iceyio/ryzen-power-manager/releases/latest/download/install.sh | bash
```

The installer uses the Arch package, the `.deb` on Debian and Ubuntu, or the `.rpm` on Fedora and openSUSE (both include `ryzenadj`), and installs static binaries elsewhere. To install a package by hand, download it from the [latest release](https://github.com/iceyio/ryzen-power-manager/releases/latest), then:

```sh
sudo apt install ./ryzen-power-manager-x86_64.deb                         # Debian, Ubuntu
sudo dnf install ./ryzen-power-manager-x86_64.rpm                         # Fedora
sudo zypper install --allow-unsigned-rpm ./ryzen-power-manager-x86_64.rpm  # openSUSE
sudo tdpctl repair   # start tdpd and join the tdp group
```

### Package repositories (automatic updates)

Signed repositories on the [Open Build Service](https://build.opensuse.org/package/show/home:iceydev/ryzen-power-manager) bring new versions with your normal system updates. After installing, run `sudo tdpctl repair` to start `tdpd` and join the `tdp` group.

<details>
<summary>Fedora 44, 45</summary>

```sh
sudo dnf config-manager addrepo --from-repofile=https://download.opensuse.org/repositories/home:/iceydev/Fedora_$(rpm -E %fedora)/home:iceydev.repo
sudo dnf install ryzen-power-manager
```

</details>

<details>
<summary>openSUSE Tumbleweed, Leap 16.0</summary>

```sh
sudo zypper addrepo https://download.opensuse.org/repositories/home:/iceydev/openSUSE_Tumbleweed/home:iceydev.repo   # Leap: openSUSE_Leap_16.0
sudo zypper refresh && sudo zypper install ryzen-power-manager
```

</details>

<details>
<summary>Debian 13, Ubuntu 26.04</summary>

The Debian 13 package has no `tdp-gui`: Debian's Rust is too old for it.

```sh
repo=Debian_13   # Ubuntu: xUbuntu_26.04
curl -fsSL https://download.opensuse.org/repositories/home:/iceydev/$repo/Release.key | gpg --dearmor | sudo tee /etc/apt/keyrings/ryzen-power-manager.gpg >/dev/null
echo "deb [signed-by=/etc/apt/keyrings/ryzen-power-manager.gpg] https://download.opensuse.org/repositories/home:/iceydev/$repo/ /" | sudo tee /etc/apt/sources.list.d/ryzen-power-manager.list
sudo apt update && sudo apt install ryzen-power-manager
```

</details>

<details>
<summary>Arch Linux</summary>

```sh
key=$(mktemp) && curl -fsSLo "$key" https://download.opensuse.org/repositories/home:/iceydev/Arch/x86_64/home_iceydev_Arch.key
sudo pacman-key --add "$key"
sudo pacman-key --lsign-key "$(gpg --with-colons --show-keys "$key" | awk -F: '/^fpr/ {print $10; exit}')"
printf '\n[home_iceydev_Arch]\nServer = https://download.opensuse.org/repositories/home:/iceydev/Arch/$arch\n' | sudo tee -a /etc/pacman.conf
sudo pacman -Syu ryzen-power-manager
```

</details>

<details>
<summary>NixOS (flake)</summary>

```nix
# flake.nix
inputs.ryzen-power-manager.url = "github:iceyio/ryzen-power-manager";

# in your nixosSystem's modules:
ryzen-power-manager.nixosModules.default
{
  services.ryzen-power-manager.enable = true;
  services.ryzen-power-manager.iomemRelaxed = true;   # skip with the ryzen_smu module
  users.users.<you>.extraGroups = [ "tdp" ];
}
```

</details>

> **Note:** `ryzenadj` needs access to the SMU. Without Secure Boot, the installer can add the `iomem=relaxed` kernel parameter for you. With Secure Boot on, that parameter is blocked, so install the [`ryzen_smu`](https://github.com/amkillam/ryzen_smu) kernel module instead.

<details>
<summary>Build from source or uninstall</summary>

**Arch Linux (PKGBUILD):**

```sh
cd packaging && makepkg -si
```

**Debian, Ubuntu, Fedora, openSUSE (.deb and .rpm, Rust 1.88+):** needs `cmake`, `pkg-config` and the libpci headers; downloads `ryzenadj` and `nfpm`.

```sh
packaging/make-packages.sh
bash install.sh dist/ryzen-power-manager-x86_64.deb   # or .rpm
```

**Other distros (tarball):**

1. Add the static Rust target:
   ```sh
   rustup target add x86_64-unknown-linux-musl
   ```
2. Build and install daemon, CLI, and tray (Rust 1.85+):
   ```sh
   packaging/make-tarball.sh
   bash install.sh dist/ryzen-power-manager-x86_64-linux.tar.gz
   ```
3. Optional — include `tdp-gui` (Rust 1.88+) by passing its tarball as well:
   ```sh
   packaging/make-gui-tarball.sh
   bash install.sh dist/ryzen-power-manager-x86_64-linux.tar.gz dist/ryzen-power-manager-gui-x86_64-linux.tar.gz
   ```

**Uninstall:**

```sh
sudo tdpctl uninstall
```

_(Or click **Settings → Uninstall** in `tdp-gui`.)_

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

> **Note:** System tray starts automatically at login via `tdp-tray.service`. On standalone compositors without `graphical-session.target`, start it manually (e.g. `exec-once = tdp-tray` on Hyprland).

## Configuration

Profiles and daemon settings live in `/etc/ryzen-power-manager/config.toml` (editable via `tdp-gui`, or as root followed by `tdpctl check-config && tdpctl reload`).

See [docs/configuration.md](docs/configuration.md) for the full schema and all options.
