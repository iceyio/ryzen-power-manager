# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## [Unreleased]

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

[Unreleased]: https://github.com/isaiah76/ryzen-tdp-manager/compare/v0.1.1...HEAD
[0.1.1]: https://github.com/isaiah76/ryzen-tdp-manager/releases/tag/v0.1.1
[0.1.0]: https://github.com/isaiah76/ryzen-tdp-manager/releases/tag/v0.1.0
