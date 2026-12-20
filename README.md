# mechctl

Small, purpose-built power and fan control for Mechrevo (Uniwill EC) laptops, in Rust.
Built and tested on a Mechrevo Wujie 14XA (board `X4HP4NAL`) on CachyOS/GNOME, as a lighter
alternative to TUXEDO Control Center. Layout is modelled on z13ctl/z13gui.

| Crate | What |
|---|---|
| `crates/mech-core` | Shared types, fan curves and the control governor (pure, unit tested), sysfs readers, daemon client |
| `crates/mechctl` | CLI and root daemon. JSON-lines API on `/run/mechctl/mechctl.sock` (group `wheel`) |
| `crates/mechgui` | Tray icon (right-click: power profile, fan profile) and an iced window with the same controls |

## What it does

- **Power profiles** (Power saver / Balanced / Performance) through power-profiles-daemon, so GNOME's own
  quick settings stay in sync. Falls back to ACPI `platform_profile` without it.
- **Fan profiles**: `Auto` (the EC's own control), `Silent`, `Balanced`, `Performance`, `Max`, plus any you
  define in `/etc/mechctl/profiles.toml` (see `packaging/profiles.example.toml`).
- Choices persist across reboots (`/var/lib/mechctl/state.json`).
- Live readout: fan duty (RPM only if a driver exposes it), CPU/iGPU/SSD temperature, battery.

```
mechctl status                 # everything
mechctl fan Balanced           # or: mechctl fan   (shows current + choices)
mechctl power performance
mechctl fan-auto               # emergency: fans back to the EC, no daemon needed (root)
```

## Install

    packaging/install.sh           # builds, installs, enables the daemon and the tray
    packaging/install.sh --uninstall

Needs the `tuxedo_io` kernel module (from `tuxedo-drivers`/`mechrevo-drivers-dkms`) for fan control and
`power-profiles-daemon` for power profiles. GNOME has no native tray: install an AppIndicator extension.
mechctl does not need TCC (`tccd`). Fan control is the only thing that needs `tuxedo_io`.

## Safety design

Manual fan control means this program decides the fan speed, and the EC keeps whatever speed it was last
given. So:

- The daemon starts, and always stops, with the fans on `Auto`. `ExecStopPost` runs `mechctl fan-auto`
  however the process ends (clean exit, crash, `kill -9`, watchdog). Tested with `kill -9`.
- `panic = "abort"`, and a systemd watchdog (60 s) restarts a hung daemon.
- Whatever a profile says, the governor forces at least 80 % at 85 C and 100 % at 92 C.
- No temperature reading = no manual control. Losing the reading, or any failed EC write, drops back to `Auto`
  and shows a warning.
- Speeds go up immediately and come down only after 10 s and 3 C of margin, so a boundary doesn't make the fan hunt.
- After suspend/resume the EC's custom fan table may be gone, so it is torn down and re-armed.

## Why it polls so little

`tuxedo_io` EC reads cost about **40 EC interrupts (ACPI GPE 0x0D) each**. TCC's fan worker polled them
several times a second, which is the audible ticking (about 280 interrupts/s). mechctl reads only
`k10temp`/`amdgpu` hwmon for the control temperature (nearly free), writes the EC only when the target speed changes,
and caches everything else. Measured idle floor 0.8/s; with the daemon on a manual profile 1.2/s; with a client
polling status every second 1.3/s. See `docs/ec-notes.md` for the measurements.

## Known limits

- **No RPM** while `tuxedo_io` is the fan interface (it only exposes duty). The kernel's `uniwill-laptop` driver can
  show RPM but conflicts with `tuxedo_io`, and refuses MECHREVO unless loaded with `force=1`.
- The first switch from Auto to a manual profile takes ~13 s: the driver writes ~100 EC bytes to build its fan table.
  The window and tray stay responsive meanwhile.
- Curves are applied by the daemon at 1 Hz, not by the EC. If the daemon stops, `ExecStopPost` hands control back.
- Only tested on one machine. The ioctl numbers are checked against the driver header by a unit test.
- tccd (if still enabled) also applies CPU/ODM profiles on AC changes and may fight power-profiles-daemon. mechctl
  does not touch tccd.

## Possible next steps

- Program the curve into the EC's own fan table (`0x0f00-0x0f5f`) so the EC enforces it with no daemon.
- Charge limit (today an earlier shell script does it through `acpi_call`).
- Auto-switch profiles on AC/battery.
