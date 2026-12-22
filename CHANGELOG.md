# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## [Unreleased]

## [2.4.1] - 2026-12-22

### Added

- `install.sh --nogui` installs the latest release without the settings window.

## [2.4.0] - 2026-12-22

### Added

- `ryzen-power-manager-nogui`, a package without the settings window, as a
  `.deb`, `.rpm` and Arch package and in the Open Build Service repositories.

### Fixed

- `.deb`: removing the package and installing it again left `tdpd` off.

## [2.3.4] - 2026-12-22

### Changed

- Repair and Uninstall in `tdp-gui` always ask for the password. Saving
  settings no longer unlocks them for a few minutes.
- `tdpd` no longer restarts every 5 seconds when its config is broken or the
  CPU is unsupported. Fix the config, then run `sudo tdpctl repair`.

### Fixed

- Undervolt, graphics clock, skin temperature and APU power were never applied
  when `ryzenadj` could set limits but not read the power table.
- A CPU setting (such as `boost = false`) stayed in force after switching to a
  profile that leaves it out. It now goes back to its stock value.
- `tdp-gui`: edits made while a save was running were lost. They now wait for
  the save to finish.
- A profile switched twice within 2 seconds, about 10 seconds after sleep,
  could miss its CPU settings.
- With `grubby` installed, `tdpd` ran it on every periodic reapply.
- `install.sh` pointed to a Troubleshooting section that does not exist.

## [2.3.3] - 2026-12-20

### Fixed

- The tray icon vanished from some tray bars while the daemon was
  unreachable: the tray asked for attention but sent no attention icon.

## [2.3.2] - 2026-12-20

### Changed

- A new install of the `.deb`, `.rpm` or Arch package adds the user who ran
  `sudo` or `pkexec` to the `tdp` group and, when `tdpctl check-config` passes
  (a supported CPU), enables and starts `tdpd`. Upgrades still only restart a
  running `tdpd`. Power-limit access (`iomem=relaxed`) stays with
  `sudo tdpctl repair`.

## [2.3.1] - 2026-12-19

### Fixed

- A race in the smoke test failed the Arch package build of 2.3.0, so 2.3.0
  was tagged but never released; 2.3.1 is the same code.

## [2.3.0] - 2026-12-19

### Added

- Signed package repositories on the Open Build Service (`home:iceydev`) for
  Fedora 44 and 45, openSUSE Tumbleweed and Leap 16.0, Debian 13 (without
  `tdp-gui`: its Rust is 1.85), Ubuntu 26.04 and Arch, so updates arrive with
  the system's own. Built offline from one tarball with the crates and
  `ryzenadj` vendored; CI builds each recipe in that distro's container.
- A Nix flake with the package and a NixOS module
  (`services.ryzen-power-manager`: `enable`, `iomemRelaxed`, `tray.enable`),
  tested on a NixOS VM in CI.
- On NixOS, `tdpctl repair` says what to set in `configuration.nix` instead of
  enabling `tdpd`, running `gpasswd` or editing GRUB, and `tdpctl uninstall`
  refuses.

## [2.2.0] - 2026-12-19

### Added

- `.deb` and `.rpm` packages for Debian, Ubuntu, Fedora and openSUSE, built
  on glibc 2.35 with `ryzenadj` bundled in `/usr/libexec/ryzen-power-manager`
  (its source is attached to each release). `install.sh` uses them with apt,
  dnf or zypper, replacing an earlier tarball install under `/usr/local`, and
  CI installs them in each distro's container.
- `tdpd` runs the bundled `ryzenadj` when it is there, else `ryzenadj` on
  `PATH`.
- `tdpctl uninstall` removes a `.deb` with `dpkg --purge` and an `.rpm` with
  `rpm -e`; before, it treated them as tarball installs.
- `install.sh` takes a locally built GUI tarball as a second argument after
  the main tarball. The README's build-from-source step passed it alone,
  which `install.sh` rejected.

### Fixed

- `tdpd`: A closed `tdp-tray` connection now frees its subscriber slot within
  30 s. Before, it stayed until the daemon state next changed, so after 8 tray
  restarts on a docked laptop the tray reported "too many subscribers".
- `tdpd`: `state.json` is flushed to disk before it replaces the old file, so
  a power loss can no longer leave it empty and reset the pinned profile and
  stock CPU values.

### Changed

- `install.sh`: Now runs `tdpctl repair` to add `iomem=relaxed`, replacing its
  own GRUB and grubby code, so one GRUB editor is left instead of two.
- `tdpctl uninstall` and the Uninstall dialog in `tdp-gui` now say when
  `iomem=relaxed` is still set and how to remove it.
- `tdpd`: Each socket client is served on its own thread again, replacing the
  worker pool; `ryzenadj` runs again with thread-drained pipes instead of
  `pidfd` and `poll`.
- Release workflow actions are pinned to commits, and the PKGBUILD carries
  the source checksum.

## [2.1.0] - 2026-12-17

### Changed

- `tdpd`: Switched telemetry and `ryzenadj --info` power sampling to a 15 s
  on-demand lease (`Request::History`), eliminating periodic background
  `ryzenadj --info` spawns and sensor reads when `tdp-gui` is closed.
- `tdp-core`, `tdpd`, `tdp-gui`: Collapsed three `/sys/class/power_supply`
  directory walks into a single pass (`power::read_power`), cached static
  `CpuCaps` and CPU/GPU sensor sysfs paths at startup, and read only the
  aggregate `cpu ` line of `/proc/stat`.
- `tdp-core`, `tdpd`, `tdp-tray`: Replaced `tdp-tray`'s 5 s double-connection
  polling with a persistent `Request::Subscribe` push stream (with automatic
  polling fallback for older daemons), single-round-trip menu actions, and a
  bounded reusable worker pool in `tdpd`.
- `tdp-core`: Replaced helper pipe-drain threads and the 20 ms `try_wait`
  polling loop in `process::output_with_timeout` with single-threaded
  non-blocking `poll(2)` + `pidfd_open`.

## [2.0.3] - 2026-12-17

### Changed

- `tdp-gui`: Replaced the top navigation bar with a vertically centered
  floating pill sidebar on the left containing stacked icon + label tabs.
- `tdp-gui`: Restored pure-white light-mode cards and neutral surfaces with
  softer slate-gray text (`#3b3f46`), lighter orange (`#ff9442`) and light
  sky-blue (`#70beff`) accents, and clearer chart fills on white.
- `tdp-gui`: Enlarged the **Status** tab's CPU/iGPU header and telemetry
  cards/gauges, promoted **Power Usage** and **Battery Draw** to main card
  headings, and removed the redundant `"Power"` title and colour dots.

## [2.0.2] - 2026-12-17

### Added

- `tdp-gui`: Brand icon and **Ryzen TDP Manager** title in the navigation bar
  alongside icon-labelled, semibold tabs.
- `tdp-gui`: Detected CPU and iGPU model names displayed in a frameless header
  on the **Status** tab.

### Changed

- `tdp-gui`: Reworked the light theme with warm stone/paper surfaces, deeper
  burnt-orange primary accents with improved WCAG AA contrast, and harmonized
  built-in control styling.
- `tdp-gui`: Replaced the boxed **Mode** card on the **Status** tab with a
  single unified profile dropdown (`Auto (<Profile>)` / manual profiles) in
  the header.
- Replaced the app, desktop, and system tray icons with the new rounded-square
  lightning emblem.

## [2.0.1] - 2026-12-17

### Added

- AMD iGPU usage/clock (`amdgpu` sysfs) and discharging battery draw
  (`power_now` / `current_now × voltage_now`) telemetry in `tdp-core`,
  recorded in `tdpd`'s `history` reply with local sysfs fallback in `tdp-gui`.
- Native UI scaling for `tdp-gui` (**Settings → General → Scale**, persisted as
  `scale` in `~/.config/ryzen-power-manager/gui.toml`, or overridden via
  `TDP_GUI_SCALE`), resizing the window proportionally.

### Changed

- `tdp-gui`: Redesigned the **Status** tab into a **Paired Domains** layout—
  combining `Power usage` and `Battery draw` on a shared Watt chart with active
  limit lines, pairing the 270° CPU clock gauge with `CPU usage` bars and a
  dual-axis history chart aligned beside the stacked `Temperature` and `iGPU`
  cards.

### Fixed

- `tdp-gui`: Embedded vertical scrollbars with spacing across all scrollable
  views so scrollbars no longer float over cards or controls.

## [2.0.0] - 2026-12-16

### Added

- Per-profile CPU tuning (`power_mode`, `energy_pref`, `governor`, `boost`,
  `max_clock_mhz`) via sysfs (`acpi-cpufreq`, `amd-pstate` and ACPI platform
  profiles), leaving settings managed by other power tools (`TLP`,
  `power-profiles-daemon`, `tuned`, `auto-cpufreq`, `asusd`, `cpupower`,
  `system76-power`) alone.
- Per-profile graphics clock range (`gfx_min_mhz`, `gfx_max_mhz`), surface
  temperature limit (`skin_temp_c`), APU power limit with an AMD dGPU
  (`apu_power_w`) and all-core Curve Optimizer offset (`undervolt`, behind
  `allow_undervolt` and bounded by `undervolt_min`, reset to `0` once when
  disabled), applied in a separate per-family `ryzenadj` call.
- `tdp-gui`: Power, CPU and Graphics sections in the profile editor with lock
  and SMU access labels, direct numeric entry on slider rows (with pause snap),
  and **Start at login** via `tdp-tray.service`.
- `tdpctl repair` can add `iomem=relaxed` to GRUB / `grubby` after confirmation
  (`--yes` skips the prompt; `tdp-gui`'s Repair dialog asks via **Allow power
  limits?** and offers **Skip** when other checks can still be fixed).
- Single-instance lock for `tdp-tray`; `tdp-gui` starts the tray when needed
  and tray **Quit** closes `tdp-gui`.

### Changed

- The project is now called `ryzen-power-manager`, since it tunes more than
  power limits. The config moved to `/etc/ryzen-power-manager/config.toml`
  and the state to `/var/lib/ryzen-power-manager`; the package and
  `install.sh` move an existing install over. The `tdpd`, `tdpctl`,
  `tdp-gui` and `tdp-tray` commands, `tdpd.service` and the `tdp` group keep
  their names.
- `tdpd` applies power limits even without `iomem=relaxed` (skipping them only
  under kernel lockdown / Secure Boot), and leaves CPU settings alone on
  periodic, retry and resume follow-up reapplies so power mode hotkeys keep
  working.

### Fixed

- `tdpctl repair` ignores `--socket` when run via `pkexec` and adds system
  sbin directories when running boot-loader tools; `tdpctl uninstall` requires
  `--yes` when run without a terminal.
- `tdpd` skips `ryzenadj --info` polling under Secure Boot and prioritizes
  deferred profile switches over `LIMITS_ONLY` ticks.
- `tdp-core` caps `acpi-cpufreq` writable max clock to
  `scaling_available_frequencies`, runs `grubby` only when needed, and avoids
  duplicate `max_clock_mhz` errors across policies.
- `tdp-tray` skips idle D-Bus updates when the polled view is unchanged.
- `tdp-gui` ignores empty `XDG_CONFIG_HOME` for autostart overrides, returns
  unknown autostart state when `systemctl --user` is unreachable, clears stale
  typed values on profile delete/reload, and stops filling `undervolt = 0`
  into profiles.
- `install.sh` checks `/usr/sbin` and `/sbin`, avoids re-prompting when
  `iomem=relaxed` is already configured before reboot, and requires `PKGBUILD`
  confirmation for AUR builds of `ryzenadj`.

## [1.0.0] - 2026-12-16

### Added

- `tdp-gui`, a settings window: live temperature and power usage with
  5-minute graphs, profile editing (create, rename and delete custom
  profiles; reset built-in ones), and the daemon settings. Saving goes
  through polkit and `tdpctl apply-config`.
- `tdpd` records the last five minutes of temperature (every 2 s) and power
  usage (every 5 s, from `ryzenadj --info`) and serves them with a new
  `history` request, so the settings window's graphs keep their history
  after it is closed and reopened.
- `tdpctl apply-config`, which checks a config sent on stdin and writes it
  only if the file is unchanged and `[advanced]` and `[envelope]` are kept.
- The tray has a **Settings** item that opens `tdp-gui` when it is installed.
- Releases include a `SHA256SUMS` file, and `install.sh` checks the package or
  tarball it downloads against it.
- `tdp-gui` shows CPU clock and CPU usage next to temperature and power
  usage, with 5-minute graphs. `tdpd` records both in its `history` reply.
- `tdp-gui` has an About tab (device, processor, graphics, cores, clock,
  power range, SMU access, kernel, version, and credits).
- `tdpctl repair`, `tdpctl restart` and `tdpctl uninstall`, which may run
  through pkexec. `tdp-gui`'s Settings tab uses them for **Repair**,
  **Restart**, **Re-detect hardware** and **Uninstall**, and also has
  **View logs** and **Reset all settings**.

### Changed

- `tdp-gui`'s Settings tab is grouped into General, Power source, Service and
  Hardware & reset, with plainer labels ("Plugged in", "On battery", "Low
  battery level", "Reapply every", "Mode at startup").
- The polkit prompt now reads "Authentication is required to manage
  ryzen-tdp-manager".

### Fixed

- A failed apply is retried once after 10 s instead of waiting for the next
  periodic apply.
- After `ryzenadj` hangs and is killed, client requests no longer run it
  again until the daemon's own apply succeeds. Their applies are deferred to
  the event loop and `--info` is skipped, so clients queued behind a hung call
  no longer time out.
- `tdp-gui`: Settings tab keeps Repair and Uninstall accessible when the
  config is broken and reloads after Repair; About splits graphics on `"with"`
  CPUs; HX-class power graph axes scale cleanly; renamed pinned profiles stay
  protected from deletion; tab switches clear stale notices.
- `install.sh` checks `tdpctl check-config` before starting `tdpd` on
  unsupported CPUs.
- `tdpctl uninstall` runs subprocesses under `LC_ALL=C`; `tdpctl repair`
  creates a missing config directory; `write_atomic` uses unique temp files.

## [0.1.4] - 2026-12-15

### Added

- `install.sh` works on any systemd x86_64 distribution and can be piped
  straight into `bash`. Arch keeps the pacman package; other distributions get
  static (musl) binaries under `/usr/local` from the new
  `ryzen-tdp-manager-x86_64-linux.tar.gz` release asset.
- `install.sh` installs `ryzenadj` when it is missing: from the AUR on Arch
  (with `paru`, `yay` or `makepkg`), otherwise built from the pinned and
  checksummed v0.19.0 source with build tools from `apt-get`, `dnf` or
  `zypper`.
- `install.sh` adds `iomem=relaxed` with `grubby` (Fedora) or `update-grub` /
  `grub2-mkconfig` where those are the distribution's GRUB tools.
- CPU detection: Ryzen Z-series handhelds and the suffix-less Ryzen 200 series
  (e.g. Ryzen 7 260) use the U (15 W) envelope instead of needing `force`.
- CI runs the installer in Debian, Ubuntu, Fedora, openSUSE Leap and Arch
  containers, and shellcheck on every script.

- `tdpd`: optional `low_battery_percent` and `low_battery_profile` in
  `[daemon]`. In auto mode on battery, the daemon switches to the low-battery
  profile at or below that charge and back once it is 5 points higher or AC
  returns.
- New `eco` profile (6 / 6 / 8 W, 70 °C), the lowest the envelope allows. The
  shipped config uses it below 20 % battery.

### Fixed

- `install.sh` no longer fails at exit under `set -u` (its cleanup trap used a
  variable that had gone out of scope), and it gives the terminal to `pacman`,
  `sudo` and prompts when piped into `bash`.
- `tests/smoke.sh`: `grep -q` no longer races `pipefail`.
- `tdp-tray`: no longer exits when it starts before the panel that hosts tray
  icons (common with compositor autostart); it waits and registers once the
  host appears.

### Changed

- `tdp-tray`: replaced the per-profile tray icons with a single app icon
  (`24×24`, `32×32`, `64×64`, and the `256×256` desktop icon). Daemon problems
  are still shown through the tray status and a `dialog-warning` menu item.
- Release builds use LTO, one codegen unit and stripped binaries.
- Bumped `png` to 0.18 and enabled Clippy pedantic lints workspace-wide.
- CI checks the 1.85 MSRV and runs `cargo-deny` (advisories, licenses,
  sources).

## [0.1.3] - 2026-12-13

### Changed

- `tdp-tray`: replaced generic symbolic theme icon with custom embedded CPU
  chip icons (`24×24`, `32×32`, `64×64`) colored by active profile tier
  (`silent`, `balanced`, `performance`, `turbo`, and `warning`), plus a `256×256`
  desktop/autostart icon installed to `hicolor`.
- `tdp-tray`: simplified the dropdown menu to wattage-sorted profile radio
  buttons, an `Auto (AC / Battery)` radio toggle (graying out and disabling
  profile selection while Auto is enabled), and `Quit`.
- `tdp-tray`: enabled `MENU_ON_ACTIVATE` for single-click menu opening, enriched
  the hover tooltip with active limits/mode/CPU details, and added a
  `Retry Connection` action when the daemon is unavailable.

## [0.1.2] - 2026-12-12

### Fixed

- `install.sh`: avoid `pipefail` `SIGPIPE` in SMU and group checks, handle
  trailing comments and spaces in GRUB edits, preserve `/etc/default/grub`
  permissions and backups, and handle non-TTY runs safely.
- `tdpd`: cap concurrent client socket threads to prevent thread exhaustion.
- `tdp-core`: detect `USB_*` sysfs charger types (`USB_PD`, `USB_C`, etc.)
  for AC power detection.
- `tdpctl detect`: report config read/parse errors and missing explicit
  `--config` paths instead of silently falling back to built-in defaults.
- `tdp-tray`: prevent stale background polls from overwriting recent clicks,
  keep action errors visible for 15 s, short-circuit failed polls, and reuse
  the returned `Status` after menu actions.

### Removed

- Removed the legacy `legacy/tdp-control.sh` script.

## [0.1.1] - 2026-12-12

### Added

- `install.sh`: installs the release package with pacman, adds you to the
  `tdp` group, checks SMU access (offering to add `iomem=relaxed` to GRUB)
  and starts `tdpd`. It keeps a config left by a manual install.
- Release workflow: each `v*` tag builds the Arch package and attaches it and
  `install.sh` to a GitHub release.

## [0.1.0] - 2026-12-12

First release. Replaces the `tdp-control.sh` script (kept in `legacy/`).

### Added

- `tdpd` daemon: applies named profiles from a root-owned config and
  reapplies them on AC changes (barrel and USB-C chargers), on resume and
  again 10 s later, and on a configurable interval (default 60 s, minimum
  30 s). Auto (AC/battery) and manual modes, persisted across restarts.
- `tdpctl` CLI: `status`, `list`, `set`, `auto`, `reapply`, `reload`,
  `detect`, `check-config`, with `--json` output.
- `tdp-tray` StatusNotifierItem tray.
- CPU class detection (U, H/HS, HX, including "Ryzen AI" names) with
  per-class envelopes; desktop and unknown CPUs refused unless forced.
- Safety limits: `ryzenadj` calls time out after 10 s, client commands run it
  at most once every 2 s, and live `--info` values are opt-in and cached for
  5 s.
- Packaging: systemd unit, sysusers group `tdp`, XDG autostart entry, PKGBUILD.

### Fixed (compared with the legacy script)

- CPU core current limits are no longer applied to the SoC rail. Only power
  and temperature limits are set by default; VDD and SoC current limits are
  opt-in.
- `balanced` is now stock-like (15 W) for U-class chips instead of 12 W.
- All values are validated against the CPU envelope, with
  `stapm ≤ slow ≤ fast`; no more octal parsing of inputs like `08`.
- Limits are reapplied after reboot, resume, AC changes and firmware resets.
- `ryzenadj --info` parsing is case-insensitive and reports clearly when the
  power table is unavailable.

[Unreleased]: https://github.com/iceyio/ryzen-power-manager/compare/v2.4.1...HEAD
[2.4.1]: https://github.com/iceyio/ryzen-power-manager/releases/tag/v2.4.1
[2.4.0]: https://github.com/iceyio/ryzen-power-manager/releases/tag/v2.4.0
[2.3.4]: https://github.com/iceyio/ryzen-power-manager/releases/tag/v2.3.4
[2.3.3]: https://github.com/iceyio/ryzen-power-manager/releases/tag/v2.3.3
[2.3.2]: https://github.com/iceyio/ryzen-power-manager/releases/tag/v2.3.2
[2.3.1]: https://github.com/iceyio/ryzen-power-manager/releases/tag/v2.3.1
[2.3.0]: https://github.com/iceyio/ryzen-power-manager/releases/tag/v2.3.0
[2.2.0]: https://github.com/iceyio/ryzen-power-manager/releases/tag/v2.2.0
[2.1.0]: https://github.com/iceyio/ryzen-power-manager/releases/tag/v2.1.0
[2.0.3]: https://github.com/iceyio/ryzen-power-manager/releases/tag/v2.0.3
[2.0.2]: https://github.com/iceyio/ryzen-power-manager/releases/tag/v2.0.2
[2.0.1]: https://github.com/iceyio/ryzen-power-manager/releases/tag/v2.0.1
[2.0.0]: https://github.com/iceyio/ryzen-power-manager/releases/tag/v2.0.0
[1.0.0]: https://github.com/iceyio/ryzen-power-manager/releases/tag/v1.0.0
[0.1.4]: https://github.com/iceyio/ryzen-power-manager/releases/tag/v0.1.4
[0.1.3]: https://github.com/iceyio/ryzen-power-manager/releases/tag/v0.1.3
[0.1.2]: https://github.com/iceyio/ryzen-power-manager/releases/tag/v0.1.2
[0.1.1]: https://github.com/iceyio/ryzen-power-manager/releases/tag/v0.1.1
[0.1.0]: https://github.com/iceyio/ryzen-power-manager/releases/tag/v0.1.0
