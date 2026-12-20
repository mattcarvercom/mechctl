# mechctl

Small, purpose-built power, fan and battery control for Mechrevo (Uniwill EC) laptops, in Rust.
Built and tested on a Mechrevo Wujie 14XA (board `X4HP4NAL`, BIOS N.1.10MRO18) on CachyOS/GNOME, to replace TUXEDO Control Center.
Layout is modelled on z13ctl/z13gui.

| Crate | What |
|---|---|
| `crates/mech-core` | Shared types, sysfs readers, daemon client |
| `crates/mechctl` | CLI and root daemon: EC access over `acpi_call`, fan profile, power profile, charge limit. JSON-lines API on `/run/mechctl/mechctl.sock` (group `wheel`) |
| `crates/mechgui` | Tray icon (right-click menu) and an iced window. Manrope font embedded (OFL, see `assets/fonts/OFL.txt`) |

## What it does

- **Power profile**: Power saver / Balanced / Performance, through power-profiles-daemon (so GNOME's quick settings stay in sync).
- **Fan profile**: **Auto** (the firmware's own curve) or **Max** (both fans at 100 %, held by the EC). There is deliberately nothing in between, see below.
- **Charge limit**: Off / 60 / 70 / 80 / 90 %. Holds the battery near the limit while on AC. On by default at 80 %.
- **Real RPM** for both fans, read from the EC's tachometer registers, plus CPU / iGPU / SSD temperature, battery, and a two-minute history.
- **Tray icon**: a rounded tile. The **letter is the fan profile** (A = Auto, M = Max; S/B/P/C are reserved for future profiles). The **power profile** is the
  tile colour (green / indigo / orange) **and** a one-to-three pip meter along the bottom, so it still reads without colour. Tooltip and menu
  show the full state and live RPM.

```
mechctl status                 mechctl fan Max | Auto         mechctl power performance
mechctl charge 80 | off        mechctl fan-auto               (emergency, root, no daemon)
mechctl charge-restore         (release the charge gate, root, no daemon)
mechgui [--tray]               (window and tray; --tray starts hidden)
```

## Install

    packaging/install.sh             # build, install, enable the daemon and the tray
    packaging/install.sh --uninstall

Needs `acpi_call` (the daemon loads it; keep `/etc/modules-load.d/acpi_call.conf`) and `power-profiles-daemon`. GNOME has no native tray:
install an AppIndicator extension. Does not need TCC, `tuxedo_io` or any TUXEDO software.

## Why only Auto and Max

On this firmware the EC holds exactly two fan behaviours without the host polling it: its own Auto, and full-fan mode. A duty written through
the vendor (`tuxedo_io`) path is a transient that decays back to Auto at ~3 points/s, and each write costs ~40 EC interrupts, so holding a custom
speed means rewriting it every second: that is what made TCC audibly tick (~281 interrupts/s). The EC's fan table and the other mode bits did not
give a held intermediate speed. Details and measurements: `docs/ec-notes.md`. If a future BIOS changes this, curves can come back.

## Safety

- The daemon always starts with the fans on Auto, and the fan profile is never restored from disk (Max must not survive a reboot or crash).
- `ExecStopPost` runs `mechctl fan-auto` and `mechctl charge-restore` however the daemon ends (clean exit, crash, `kill -9`, watchdog), so the EC is never
  left in Max or holding the charge gate. A suspend hook releases the charge gate before sleep; the daemon re-engages it right after resume.
- Charge limit: acts only on BIOS `N.1.10MRO18` (the only one whose EC semantics were validated); only ever writes `0x07c3` between `0x07` and `0x04`;
  leaves any other value alone; releases on error and stops after 5 consecutive errors until you toggle it.
- A hung daemon is killed by the systemd watchdog (30 s). `panic = "abort"`.
- `/proc/acpi/call` is write-then-read, so every EC access takes an `flock` on `/run/acpi_call.lock`.

## Cost

EC reads and writes through `acpi_call` take ~0.1 ms and cost no EC interrupts. The daemon sits at the idle floor (measured 0.1 interrupts/s with the tray
running), about 3.5/s while a window polls at 1 Hz, against ~281/s for TCC.

## Known limits

- Tested on one machine. Fan and charge registers are specific to the Uniwill EC on this BIOS.
- A real suspend/resume cycle has not been run; the hook and the resume detection were exercised separately.
- The tray needs a StatusNotifier/AppIndicator host.
