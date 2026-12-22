# Troubleshooting

Start with these two commands. `repair` lists what it fixes and asks before changing the boot loader.

```sh
tdpctl status
sudo tdpctl repair
```

For more detail, read the daemon's log:

```sh
journalctl -u tdpd -b
```

## Power limits are unavailable

`tdpctl status` shows the reason in `Power limits: unavailable (...)`:

| Reason                   | Fix                                                                                      |
| ------------------------ | ---------------------------------------------------------------------------------------- |
| `Run Repair to enable`   | Run `sudo tdpctl repair`, accept adding `iomem=relaxed`, then restart the computer.      |
| `Restart to enable`      | `iomem=relaxed` is in the boot loader. Restart the computer.                             |
| `Blocked by Secure Boot` | `iomem=relaxed` has no effect. See [Secure Boot](#secure-boot).                          |

`iomem=relaxed` lets root map more physical memory through `/dev/mem`. The [`ryzen_smu`](https://github.com/amkillam/ryzen_smu) kernel module works without it.

### Repair cannot edit the boot loader

`repair` supports GRUB and `grubby`. With another boot loader, such as systemd-boot, add `iomem=relaxed` to the kernel command line yourself, then restart. Check that it is active:

```sh
grep -w iomem=relaxed /proc/cmdline
```

On NixOS, set `services.ryzen-power-manager.iomemRelaxed = true;`, run `sudo nixos-rebuild switch`, then restart.

### Secure Boot

Secure Boot usually turns on kernel lockdown, which blocks `/dev/mem`. Either:

- install the `ryzen_smu` kernel module and sign it for Secure Boot, for example with MOK, or
- turn off Secure Boot and use `iomem=relaxed`.

## Live values are missing

`Live values unavailable` means `ryzenadj` cannot read the power table. Power limits may still work: check `Last apply` in `tdpctl status`. If power limits are unavailable too, fix those first.

## Permission denied, or the daemon is not running

- **`permission denied on ...`**: you are not in the `tdp` group. Run `sudo tdpctl repair`, then log out and back in.
- **`daemon not running`**: run `sudo tdpctl repair`. If it stops again, check the config and the log:

  ```sh
  tdpctl check-config
  journalctl -u tdpd -b
  ```

`tdpd` does not restart by itself after a config error or on an unsupported CPU. If `repair` replaces a broken config, it keeps the old one as `/etc/ryzen-power-manager/config.toml.broken`.

## The CPU is not supported

`tdpctl detect` shows the CPU class. Desktop and unrecognized CPUs are off by default. To use one anyway, set this in `/etc/ryzen-power-manager/config.toml`, then run `sudo tdpctl repair`:

```toml
[advanced]
force = true
```

The limits are then those of a low-power laptop (U-class) CPU. Change them under `[envelope]`; see [configuration.md](configuration.md).

## A CPU setting is not applied

`Locked` in `tdpctl status` lists settings that another tool manages, such as TLP, power-profiles-daemon, tuned or auto-cpufreq. `tdpd` leaves those alone. To let it manage them, remove the setting from that tool or turn the tool off. For example:

```sh
sudo systemctl disable --now power-profiles-daemon
```

`Skipped` and `CPU settings FAILED` give the reason for any other setting that was not applied.

## The tray icon is missing

- Check that the tray is running: `systemctl --user status tdp-tray`.
- On compositors without `graphical-session.target`, start it yourself, for example `exec-once = tdp-tray` on Hyprland.
- The panel must support StatusNotifierItem icons. GNOME needs the [AppIndicator extension](https://extensions.gnome.org/extension/615/appindicator-support/).

## `tdp-gui` cannot save settings

Saving asks for your password through polkit. On a standalone compositor, start a polkit agent such as `hyprpolkitagent`.

## Unstable after undervolting

Set `undervolt` closer to 0 in the profile, or set `allow_undervolt = false`, then run `tdpctl reload`. If the system crashes before you can, keep `tdpd` from starting by adding `systemd.mask=tdpd.service` to the kernel command line for one boot.

## Report a problem

Open an [issue](https://github.com/iceyio/ryzen-power-manager/issues) with the output of:

```sh
tdpctl detect
tdpctl status
journalctl -u tdpd -b
```
