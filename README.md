# mechctl

Small, purpose-built control tool for Mechrevo (Uniwill EC) laptops, written in Rust.
Developed on a Mechrevo Wujie 14XA (board X4HP4NAL) running CachyOS/GNOME.
Meant as a lighter alternative to TUXEDO Control Center.

Layout (modelled on z13ctl/z13gui):

| Crate | What |
|---|---|
| `crates/mech-core` | Shared types, sysfs readers (hwmon fans/temps, battery), client for the daemon socket |
| `crates/mechctl` | CLI and daemon (`mechctl status`, `mechctl daemon`), JSON-lines API on `/run/mechctl.sock` |
| `crates/mechgui` | Tray icon (right-click menu with live readout) and an iced window for settings |

## Status

Read-only milestone. Nothing writes to hardware yet.

- Fans appear only when the kernel's `uniwill-laptop` driver is loaded. It refuses MECHREVO DMI strings, so on this
  board it needs `modprobe uniwill-laptop force=1`, and it conflicts with the TUXEDO DKMS modules (`tuxedo_keyboard`,
  `tuxedo_io`, `uniwill_wmi`, `clevo_wmi`). Tested on kernel 7.3.9: it exposes `fan1_input`, `fan2_input`, `pwm1/2`
  (read-only) and CPU/GPU temps. It does not provide `charge_control_end_threshold` or fan speed control.
- Fan speed control will need the `tuxedo_io` ioctl or raw EC writes (not started).

## Build and run

    cargo build --release
    ./target/release/mechctl status --direct     # no daemon needed
    sudo ./target/release/mechctl daemon &       # or install packaging/mechctl.service
    ./target/release/mechgui                     # tray + window

GNOME has no native tray, so mechgui needs an AppIndicator/StatusNotifier extension.

## Roadmap

1. Hide/show the window from the tray; autostart user unit.
2. Profiles (platform_profile, cpufreq/EPP), charge-guard state.
3. Fan curve control via `tuxedo_io`.

License: Apache-2.0.
