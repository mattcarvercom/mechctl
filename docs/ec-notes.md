# EC and driver notes (Wujie 14XA, X4HP4NAL, BIOS N.1.10MRO18)

All values measured on the real hardware, 2026-12-19/20. Longer narrative: `docs/hardware-and-setup.md` in the mechrevo-wujie-14xa repo.

## Cost of reading things (ACPI GPE 0x0D, one read per second, 5 s)

| Source | GPE/s |
|---|---|
| nothing | 0.8 |
| hwmon `k10temp` / `amdgpu` / battery capacity+status | ~1.2 |
| hwmon `acpitz` | 3.2 |
| sysfs `AC0/online` | 11.4 |
| `tuxedo_io` EC temperature read | 40.6 |
| `tuxedo_io` two fan-speed reads | 79.2 |
| **`acpi_call` ECRR / ECRW** | **0.0 (0.1 ms each)** |

## Registers used (through `\_SB.INOU.ECRR` / `ECRW`)

| Reg | Meaning |
|---|---|
| `0x0464/65`, `0x046C/6D` | fan 1 / fan 2 tachometer, **big-endian** RPM (also what the kernel `uniwill-laptop` driver reads) |
| `0x075B` / `0x075C` | current duty fan 1 / 2, 0..200 (read only) |
| `0x0751` | fan mode; **bit 6 = full fan mode** (both fans 100 %, held by the EC) |
| `0x07C3` | charge gate: `0x07` normal, `0x04` hold (EC runs its limit logic only in `0x04`) |
| `0x07B9` | charge limit (low 7 bits), bit 7 flag |
| `0x043E` / `0x044F` | EC CPU / GPU temperature (GPU reads 0: no dGPU) |

## What the fan EC does and does not hold

- **Two fans, driven together by the EC's Auto** (fan 2 ~10 duty points behind). At 72 C under all-core load: ~3300 / 3100 RPM.
- Full fan mode (`0x0751` bit 6): both at duty 200, ~5400 RPM, held, no interrupts, ignores any written duty.
- A duty written through `tuxedo_io` (WMI path, registers `0x1804/0x1809`, table `0x0F20/0x0F50`) jumps to the value, then **decays ~3.3 duty/s** back to Auto;
  commanded 100 was gone in <10 s. Holding it needs a rewrite every second or so, at ~40 interrupts per byte. Fan 2 never responded.
- Direct `ECRW` to `0x1804/0x1809` does not take (WMI-only registers). The custom table (`0x0F00-0x0F5F`) and the "universal fan control" flags
  (`0x07C5` bit 7, `0x07C6` bit 2) accept writes but nothing enforced a table-defined speed.
- `0x0751` bits 4/5 and the level bits: no visible effect at idle; under load, user-mode level 7 cut CPU power (die 58 C vs 68-72 C), i.e. a power limit.
- `tuxedo_io` reads of `0x1804/0x1809` fail on this firmware (`uniwill_wmi: WMI read error ... data: 0xfe`).

## ioctl numbers (tuxedo_io, x86_64; only needed if a tuxedo_io backend is ever added)

R_UW_FANSPEED 0x8008ef10, W_UW_FANSPEED 0x4008f010 (2 = ...11), W_UW_FANAUTO 0x0000f014. Raw 200 = 100 %.
First write after FANAUTO rebuilds the EC table: ~100 WMI writes, ~13 s, ~8,500 interrupts.
