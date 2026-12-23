<img src="packaging/icons/hicolor/256x256/apps/mechgui.png" alt="" width="96" align="right">

# MechRevo Control

**MechRevo Control** (short for *Mechanical Revolution Control*; the repository, CLI and daemon are called `mechctl`, the window and tray `mechgui`)
is a small, purpose-built power, fan and battery-charge control for Mechrevo laptops with a Uniwill embedded controller, written in Rust.
It replaces TUXEDO Control Center, which it does not need.

## Hardware

Built for and tested on one machine:

| | |
|---|---|
| Model | Mechrevo **Wujie 14XA**, the AMD variant of the Wujie 14X (firmware identifies it as `WUJIE Series`, DMI board name `WUJIE Series-X4HP4NAL`) |
| Processor | **AMD Ryzen 7 H 255** with Radeon 780M graphics (8 cores / 16 threads) |
| BIOS / EC | N.1.10MRO18 |
| System | CachyOS (Arch), GNOME on Wayland, kernel 7.3 |

mechrevo.com/en sells the Wujie 14 line under the name **Forza** (its "Forza 14X Pro" page is `wujie-14-x-pro`), so this laptop may be listed or called a Forza
depending on where it was bought. Which exact retail name goes with this unit's model number was not matched against those listings, and the charge-limit
logic is only enabled on the BIOS above (see Safety).

<p align="center">
  <img src="docs/img/window.png" alt="MechRevo Control window: power, fan and charge-limit controls, live RPM for both fans, a history chart and temperatures" width="420">
</p>

If the background service is missing, stopped, failed, a different version, or lacks its kernel module, the window says which in plain words and offers a
button to fix it (through the desktop's password dialog), instead of showing empty values. The About page has a switch for starting the tray at login.

<p align="center">
  <img src="docs/img/setup.png" alt="The window when the background service is not running: an explanation and a Turn it on button" width="360">
</p>

Two round buttons next to the battery status open the **settings** and **About**; a third, at the bottom right of the history chart, opens the **mini window**. The mini window is just the history chart and the
heat bars in a small window, for keeping an eye on temperatures while you work; its pin button keeps it above other windows (on Wayland desktops this restarts mechgui through XWayland, because Wayland itself does not let a program do it). The chart can show the last 2, 5,
10 or 15 minutes. Settings (hover the small "?" next to a label for its explanation) has: how often to look for a new release on GitHub (never, daily, weekly or monthly; it only asks GitHub's public release page, and
there is a "Check now" button, and the version you are running is shown beside it), which **notifications** you want (below), the language, whether closing the window keeps the app in the tray or quits it, always on top, and whether the tray starts at login.

<p align="center">
  <img src="docs/img/mini.png" alt="The mini window: history chart and temperature bars" width="300">
  <img src="docs/img/settings.png" alt="The settings page: update checks, notifications, language, closing behaviour, always on top, tray at login" width="300">
</p>

The tray icon is a rounded tile: the **letter** is the fan profile (A = Auto, M = Max; S, B, P and C are reserved for future profiles), and the
**power profile** is the tile colour (green = Power saver, indigo = Balanced, orange = Performance, grey = unknown) plus one to three pips along the bottom.

When a newer release has been found and not dismissed, the icon gets an **amber dot** in its corner (bottom row below), the tray menu starts with an
"Update available" line, and the tooltip says so, for anyone who missed the notification.

<p align="center">
  <img src="docs/img/tray-icons.png" alt="Tray tiles: letters A M S B P C across, power profiles down, and the same tiles with the update dot in the bottom row" width="360">
</p>

### Notifications

Settings → Notifications, through the desktop's standard notification service (`org.freedesktop.Notifications` on D-Bus, so GNOME, KDE and the others all show them):

- **Updates** (on by default): one notification per new version.
- **Temperatures** (off by default): a notification when the CPU, GPU or SSD stays above its level for about 20 seconds. The levels default to 90, 85 and
  70 °C and are set per sensor in 5 °C steps. After an alert it stays quiet until the temperature has fallen 8 °C below the level, and never repeats within 10 minutes.
  It is off by default because a laptop under load is often hot on purpose.

They are sent by the tray process, so they work with the window closed.

| Crate | What |
|---|---|
| `crates/mech-core` | Shared types, sysfs readers, daemon client |
| `crates/mechctl` | CLI and root daemon (`mechctl`): EC access over `acpi_call`, fan profile, power profile, charge limit. JSON-lines API on `/run/mechctl/mechctl.sock` (group `wheel`) |
| `crates/mechgui` | Window and tray (`mechgui`): tray icon (right-click menu) and an iced window. Manrope font embedded (OFL, see `assets/fonts/OFL.txt`) |

## What it does

- **Power profile**: Power saver / Balanced / Performance, through power-profiles-daemon (so GNOME's quick settings stay in sync).
- **Fan profile**: **Auto** (the firmware's own curve) or **Max** (both fans at 100 %, held by the EC). There is deliberately nothing in between, see below.
- **Charge limit**: Off / 60 / 70 / 80 / 90 %. Holds the battery near the limit while on AC. On by default at 80 %.
- **Real RPM** for both fans, read from the EC's tachometer registers, plus CPU / GPU / SSD temperature (AMD and Intel sensors; a sensor your laptop lacks is left out), battery, and a history chart (2 to 15 minutes, your choice).
- **Notifications** (optional): when a new version is out, and when the CPU, GPU or SSD stays too hot (levels you set). See below.
- **20 languages** (English, Chinese, and the 17 languages DSM supports), chosen automatically from the system or in Settings.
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

Pick one. All of them put the daemon, the tray, the launcher entry and the icons in place; none needs building from source.

| How | Command | Updates |
|---|---|---|
| **Arch / CachyOS, AUR** | `paru -S mechctl-bin` (prebuilt) or `paru -S mechctl` (builds from source) | your AUR helper |
| **Debian / Ubuntu** | download `mechctl_<ver>_amd64.deb` from the GitHub release, then `sudo apt install ./mechctl_<ver>_amd64.deb` | download the newer `.deb` and install it the same way |
| **Fedora / openSUSE** | download `mechctl-<ver>-1.x86_64.rpm`, then `sudo dnf install ./mechctl-<ver>-1.x86_64.rpm` | download the newer `.rpm` and install it the same way |
| **Any distro, tarball** | unpack `mechctl-<ver>-x86_64-linux.tar.gz`, then `packaging/install.sh` (installs under `/usr/local`) | repeat with the new tarball |

Release assets are listed in `SHA256SUMS`. There is no apt or dnf repository yet, so a package installed by hand does not update through the package manager;
the AUR is the only route that does. The window can update itself instead (next section). It flags a daemon whose version differs from its own (after a manual
update, `sudo systemctl restart mechctl`, or log out and in for the tray).

### Updating from the window

When the update check finds a newer release, the "Update available" card (and Settings → Updates) has an **Install update** button. It:

<p align="center">
  <img src="docs/img/update.png" alt="The window with the Update available card: Install update, View release and Not now" width="360">
</p>

1. downloads the release file that fits how this copy was installed: the tarball for an install under `/usr/local`, the `.deb` for a dpkg-owned install, the
   `.rpm` for an rpm-owned install with dnf. Only `https://github.com/mattcarvercom/mechctl/releases/download/...` is ever fetched, with a size limit;
2. downloads the release's `SHA256SUMS` and **refuses and deletes the file unless its SHA-256 is the one listed** for it;
3. asks for your password (the system's own dialog, through pkexec) and runs `mechctl self-update` as root, which copies the file into a folder only root can use
   *while hashing it*, checks the hash again, and installs from that copy, so what is installed is exactly what was checked. For the tarball it runs the same
   `packaging/install.sh` with `--system-only`; for `.deb` and `.rpm` it uses `apt-get` (or `dpkg`) and `dnf`. No signature or integrity check of the package
   manager is switched off;
4. offers **Restart now** to start the new version (the chart history is kept).

A copy installed by pacman (the AUR) or by an rpm system without dnf is left to its package manager, and the card says so. **What the checksum does and does not
prove:** it comes from the same GitHub release as the file, so it catches a damaged or truncated download and a mismatched mirror, but not a release that is itself
replaced by someone with write access to the repository. Release signing (a key whose public half is built into the program) would close that; it is not done yet.

The packages **only enable the service when the DMI board name is `WUJIE Series-X4HP4NAL`** (the one tested machine), and say so otherwise; the Arch packages never enable it
automatically (`sudo systemctl enable --now mechctl`, `systemctl --global enable mechgui`). Removing the package stops the daemon, and its stop hook hands the
fans and the charge gate back to the EC.

Needs `acpi_call` (packages declare it where they can: `acpi_call-dkms` on Arch, `acpi-call-dkms` on Debian and Ubuntu; for Fedora and openSUSE you supply the
module yourself, e.g. `akmod-acpi_call` from RPM Fusion, name not verified) and `power-profiles-daemon`. GNOME has no native tray: install an AppIndicator
extension. Does not need TCC, `tuxedo_io` or any TUXEDO software.

**Windows and macOS are not supported.** The daemon reaches the embedded controller through Linux's `acpi_call` and reads Linux sysfs/hwmon; a Windows port
would need a different EC backend and service, and none exists. An AppImage is not offered either: the daemon is a root systemd service plus a kernel
module, which an AppImage cannot install.

## Languages

The window and the tray menu are translated into 19 languages besides English: 简体中文, 繁體中文, 日本語, 한국어, Čeština, Dansk, Deutsch,
Español, Français, Italiano, Magyar, Nederlands, Norsk bokmål, Polski, Português (Brasil), Português (Portugal), Русский, Svenska and
Türkçe (English, Chinese and the others are the languages of Synology's DSM, the set the author's other packages target). Pick one in
Settings → Language, or leave it on Automatic, which follows the system language (`LANGUAGE`, `LC_ALL`, `LC_MESSAGES`, `LANG`, then
`/etc/locale.conf`) and uses English when the system language is not one of ours. A text with no translation is shown in English, so
nothing is ever blank. **All translations are machine-made** and have not been reviewed by native speakers; if one reads wrong, English
is the reference, and a fix is a one-line change to the language's file. The command line (`mechctl`) is English only.

Text in the Chinese languages needs a CJK font on the system (Noto Sans CJK or similar), which every Chinese desktop has.

To add or fix a translation: texts are written in English in the code as `t!("...")`; each language is a JSON file in
`crates/mechgui/locales/` mapping the English text to its translation (keep the `{names}` in braces). Then:

```
scripts/i18n.py extract         # refresh locales/template.json: every text there is to translate
scripts/i18n.py check           # per language: translated, missing, unknown, mismatched placeholders
scripts/measure-heights.py LANG # window heights for that language (needs Pillow, a display, and a built mechgui)
```

A new language also goes in the list in `crates/mechgui/src/i18n.rs` and its `GenericName[xx]`/`Comment[xx]` lines in
`packaging/mechgui.desktop`.

## Application icon

The window and launcher icon is a fan on the accent-coloured tile, drawn in code (`crates/mechgui/src/icon.rs`) so the PNGs and the SVG come from the same geometry:
`mechgui --dump-app-icon packaging/icons` regenerates `packaging/icons/hicolor/*`. The shell finds it through `packaging/mechgui.desktop`, which `install.sh` puts in
`/usr/share/applications` next to the icons; the window's app id (`mechgui`) must match that file's name and `StartupWMClass`, or the dock falls back to a generic icon.
Launching `mechgui` again (for example from the application menu) shows the existing window instead of starting a second copy.

## Versioning

One version, in the workspace `Cargo.toml` ([Semantic Versioning](https://semver.org/); changes are listed in `CHANGELOG.md`).
Every build knows exactly what it is (`crates/mech-core/build.rs`):

| Build | Reports |
|---|---|
| clean checkout of the tag `v0.1.0` | `0.1.0` |
| any other commit | `0.1.0+g<short hash>` |
| uncommitted changes to tracked files | `0.1.0+g<short hash>.dirty` |
| source tarball without git | `0.1.0` |
| `MECHCTL_BUILD_VERSION=x scripts/build.sh` | `x` (for packagers) |

Shown by `mechctl --version`, the daemon's first log line, the window footer and the About page. The daemon reports its own version too, so the window says
so when it is a different build from the daemon (for example after an upgrade where only one of them was restarted).

## Building

    scripts/check.sh     # rustfmt --check, clippy with warnings as errors, all tests (what CI runs)
    scripts/build.sh     # release build + dist/mechctl-<version>-<arch>-linux.tar.gz and its .sha256
    scripts/package.sh   # the .deb and .rpm (downloads the pinned nfpm into dist/tools on first use)

Needs a recent stable Rust. The binaries link only libc, libgcc_s and libm: the Wayland, X11, Vulkan and xkbcommon libraries are loaded at runtime,
so no `-dev` packages are needed to build. The release tarball holds `bin/`, `packaging/` (units and `install.sh`), the licence texts and the docs.

## Releasing

    scripts/bump-version.sh 0.2.0     # edits Cargo.toml and Cargo.lock, then prints the remaining steps
    # move the [Unreleased] notes in CHANGELOG.md under the new version, then:
    scripts/check.sh && git commit -am "Release 0.2.0" && git tag -a v0.2.0 -m "mechctl 0.2.0"
    git push && git push origin v0.2.0

`.github/workflows/ci.yml` runs `scripts/check.sh` and `scripts/build.sh` on every push and pull request. `.github/workflows/release.yml` runs when a `v*` tag is
pushed: it refuses a tag that does not match the Cargo version, runs the checks, builds the tarball, the `.deb` and the `.rpm` (`scripts/package.sh`, with a pinned,
checksum-verified nfpm) and attaches them with their checksums and `SHA256SUMS` to a GitHub release. It builds on Ubuntu 22.04 so the binaries run on older glibc.
After the release is up, `scripts/aur-update.sh 0.2.0` fills the version and checksums into `packaging/arch/mechctl` and `packaging/arch/mechctl-bin` (the two AUR
`PKGBUILD`s), which are then pushed to the AUR by hand.
The CI and release workflows have run on GitHub for `v0.2.0` (the tarball, `.deb`, `.rpm` and `SHA256SUMS` were built and attached). What is **not** tested yet: installing
the `.deb` and `.rpm` on Debian/Ubuntu and Fedora (their install and removal scripts have never run on those systems), and `scripts/aur-update.sh` with the AUR packages.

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

- Not affiliated with Mechrevo. The accent colour follows their site; the font is Manrope (OFL, embedded).

- Tested on one machine. Fan and charge registers are specific to the Uniwill EC on this BIOS.
- A real suspend/resume cycle has not been run; the hook and the resume detection were exercised separately.
- The tray needs a StatusNotifier/AppIndicator host.
