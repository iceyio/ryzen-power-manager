# Configuration

The config lives at `/etc/ryzen-power-manager/config.toml`. Edit it via `tdp-gui`, or as root followed by `tdpctl check-config && tdpctl reload`.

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
