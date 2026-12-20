# EC and driver notes (Wujie 14XA, X4HP4NAL, BIOS N.1.10MRO18)

## Interrupt cost of reads (ACPI GPE 0x0D, one read per second, 5 s)

| Source | GPE/s |
|---|---|
| nothing | 0.8 |
| hwmon `k10temp` Tctl | 1.2 |
| hwmon `amdgpu` edge | 1.2 |
| battery capacity+status | 1.2 |
| hwmon `acpitz` | 3.2 |
| AC `online` | 11.4 |
| `tuxedo_io` R_UW_FAN_TEMP | 40.6 |
| `tuxedo_io` R_UW_FANSPEED + R_UW_FANSPEED2 | 79.2 |

Auto vs manual fan mode with nobody polling: 1.3/s vs 1.3/s. Manual mode itself is quiet; the reads are not.

## tuxedo_io (tuxedo-drivers 0.3.9 / mechrevo-drivers 4.25.0)

Numbers produced by compiling `tuxedo_io_ioctl.h` (x86_64; the header uses `int32_t*`, so size 8):

| ioctl | value |
|---|---|
| R_HWCHECK_UW | 0x8008ec06 |
| R_UW_FANSPEED / FANSPEED2 | 0x8008ef10 / 0x8008ef11 (raw 0..200) |
| R_UW_FAN_TEMP / FAN_TEMP2 | 0x8008ef12 / 0x8008ef13 (EC temp, whole C) |
| W_UW_FANSPEED / FANSPEED2 | 0x4008f010 / 0x4008f011 (raw 0..200) |
| W_UW_FANAUTO | 0x0000f014 (no argument) |

- Raw 200 = 100 %. The driver turns <12.5 % into "off" and 12.5-25 % into 25 %.
- First write after an auto/boot makes `uw_init_fan` program the EC custom fan table: ~100 EC writes, ~13 s.
  Every `W_UW_FANAUTO` clears the driver's "initialised" flag, so every Auto -> manual switch pays this again.
- EC registers seen in the driver (not used directly by mechctl): fan duty `0x1804`/`0x1809`, EC temps `0x043e`/`0x044f`,
  mode `0x0751` (bit 0x40 = full-fan mode), custom fan table enable `0x07c5` bit 7 and `0x07c6` bit 2, CPU table
  `0x0f00` (end temp) `0x0f10` (start temp) `0x0f20` (speed), GPU table `0x0f30/0x0f40/0x0f50`, 16 zones each.
- No RPM register was verified. Candidate `0x0464`/`0x046c` read 0 with fans stopped; unverified with fans running.

## Mainline `uniwill-laptop` (kernel 7.3.9)

Refuses MECHREVO DMI unless `force=1`. Then exposes hwmon `uniwill` with `fan1_input`/`fan2_input` (RPM),
`pwm1/2` (read-only), `temp1/2`. No `charge_control_end_threshold`. Conflicts with the DKMS `tuxedo_*`/`uniwill_wmi`.
Observed: fan1 ~1955 RPM at pwm 63, 37 C (EC auto).

## Governor test (Balanced profile, 12-thread load for 45 s)

Temp 54 -> 84 C, duty 26 -> 87 %, then 10 s hold, easing to 12 % (EC: off) by 44 C. No warnings, floor never needed.
