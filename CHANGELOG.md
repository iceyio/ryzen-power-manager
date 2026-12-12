# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Changed

- AC detection also counts USB-C chargers (`USB` supplies), ignores
  peripheral supplies, and falls back to the battery status when no charger
  entry exists.
- `status` includes live `ryzenadj --info` values only when asked
  (`tdpctl status` asks, the tray does not), and the daemon caches them for
  5 s.
- `ryzenadj` calls are killed after 10 s instead of blocking the daemon.
- The daemon reapplies the profile once more 10 s after a resume, for firmware
  that resets the limits shortly after waking.
- Client commands run `ryzenadj` at most once every 2 s; quicker ones are
  applied on the next tick and reported as pending.
- Each socket client is served on its own thread, so a stalled client cannot
  block the others.
- Successful periodic reapplies are logged at debug level.
- The tray says "Daemon unavailable" instead of "Daemon not running" and shows
  rejected requests as an error line.

### Fixed

- `tdpctl status` no longer shows live values from before the last apply.

## [0.1.0]

First release. Replaces the `tdp-control.sh` script (kept in `legacy/`).

### Added

- `tdpd` daemon: applies named profiles from a root-owned config and
  reapplies them on AC changes, resume and a configurable interval
  (default 60 s, minimum 30 s). Auto (AC/battery) and manual modes, persisted
  across restarts.
- `tdpctl` CLI: `status`, `list`, `set`, `auto`, `reapply`, `reload`,
  `detect`, `check-config`, with `--json` output.
- `tdp-tray` StatusNotifierItem tray.
- CPU class detection (U, H/HS, HX, including "Ryzen AI" names) with
  per-class envelopes; desktop and unknown CPUs refused unless forced.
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

[Unreleased]: https://github.com/isaiah76/ryzen-tdp-manager/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/isaiah76/ryzen-tdp-manager/releases/tag/v0.1.0
