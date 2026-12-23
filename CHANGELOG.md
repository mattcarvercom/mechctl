# Changelog

MechRevo Control (`mechctl`).

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/). Builds that are not a clean tagged release
report `<version>+g<hash>` (see `crates/mech-core/build.rs`).

## [Unreleased]

## [0.2.2] - 2026-12-23

### Fixed

- Setting Performance (or any profile) while CPU boost is switched off no longer shows power-profiles-daemon's raw "Error writing .../boost: Invalid argument". The message now says CPU boost is switched off and what usually does that (the BIOS, a udev rule, or a tool such as TLP). Found when a rule that turned boost off on battery made Performance fail.

## [0.2.1] - 2026-12-23

### Fixed

- The "?" next to Updates in Settings still said updates are installed through the package manager or by downloading the release. It now describes Install update (download, checksum check, password, install) and says that a package-manager install is updated by the package manager.

## [0.2.0] - 2026-12-23

### Added

- **Notifications** (Settings → Notifications): a desktop notification, once per version, when an update is found (on by default), and an optional temperature alert for the CPU, GPU and SSD with a level you set for each (off by default). An alert needs the reading to stay above its level for about 20 seconds, then waits for a real cool-down and at least 10 minutes. Sent through the standard `org.freedesktop.Notifications` D-Bus service.
- A new release also puts an amber dot on the tray icon and a line at the top of the tray menu (and in the tooltip), for anyone who missed the notification. It goes away when you dismiss that version or update.
- Settings → Updates shows the running version.
- Settings and About have a round Back arrow in the top right corner (like the gear and "?" on the main window), and the Back button at the bottom sits on the right, where a dialog's confirm and cancel buttons usually are.
- **Show window** now raises a window buried behind others on Wayland (it opens a fresh window, since a tray click cannot give focus).

### Changed

- Mini window: the range buttons read 2m, 5m, 10m, 15m and the fan legend sits beside them in the top row, so the window is shorter (it grows a little when the service is not running, to fit the warning).
- The mini-window button sits next to the History title. The fan cards are titled in the fans' chart colors, which replaces the legend under the chart.
- Main window: the notes under the controls moved behind "?" icons next to Fans and Charge limit. The charge note now says that above the limit and plugged in the laptop runs from the charger and the battery is not drained (it only comes down when you unplug).
- Settings: the long explanations moved behind small round "?" icons next to each label (hover to read), so the page shows just the controls.
- The main window no longer shows the version at the bottom (it is on the About page). Escape goes back from About and Settings. The tray menu has Settings.
- Main window no longer repeats the name: the window title says MechRevo Control, the header spells out "Mechanical Revolution Control" once in small text, and the footer shows only the version.
- Each screen opens at the height its content needs (the setup screens, About and the main window no longer share one tall window) and resizes when
  the content changes; the minimum height is lower.
- Tray: a click (Activate) and a middle click now show or hide the window. GNOME's AppIndicator extension never delivers a single left click as
  Activate (it opens the menu after the double-click interval, ~0.4 s), so there a double click or middle click toggles; KDE toggles on a single click.
  The menu entry is now "Show window".

### Fixed

- The Updates and Closing button rows wrap instead of being cut off in long languages (French "Mensuel", "Quitter").
- The in-app updater: `install.sh` has a full PATH under pkexec, so a good install no longer reports "could not install".
- **Install update**: the "Update available" card (and Settings → Updates) downloads the release file that fits how this copy was installed, checks it against the release's `SHA256SUMS` (a mismatch deletes it), asks for your password and installs it through the new `mechctl self-update` (which copies the file somewhere only root can reach while hashing it, so it installs exactly what was checked), then offers **Restart now**. Tarball installs under `/usr/local`, dpkg-owned (`apt-get`) and rpm-owned with dnf are supported; pacman/AUR installs are left to pacman. `packaging/install.sh` gained `--system-only` and works without `sudo` when run as root. Developers can point the check at a local server with `MECHGUI_UPDATE_API=http://127.0.0.1:PORT/latest.json`.
- Translations: English and 19 languages (the Chinese ones and Synology DSM's set), machine-made, with a Language setting (Automatic follows the system language, English when it is not one we have). The window, the tray menu, tooltips and messages are translated; a missing translation falls back to English. Window heights are measured per language (`scripts/measure-heights.py`).
- Warnings, errors and notices carry an icon (a triangle for warnings, a cross in a circle for errors, an "i" for information) so they stand out from plain labels.
- Charge limit through the kernel when it can: if the battery has the standard `charge_control_end_threshold` attribute (the mainline `uniwill-laptop` driver provides it on boards it binds to), mechctl writes the limit there and the firmware enforces it, with no BIOS check and no EC access. Otherwise the existing EC hold (BIOS N.1.10MRO18 only) is used, as before. Covered by unit tests on a fake sysfs; not yet tried on a laptop that has the attribute.
- Power has a "?" explaining what Power saver, Balanced and Performance change; it also tells the CPU speed right now and the top speed the profile allows.
- Temperatures also read Intel laptops (`coretemp` for the CPU); a sensor a laptop does not have (Intel GPUs report one only on some chips and kernels: i915 from 6.12, xe) is left out instead of shown empty.
- The window remembers where you put it when mechgui runs as an X11 program (Always on top on a Wayland desktop), across hiding to the tray, switching between the full, mini and Settings windows, and restarts. A plain Wayland window cannot be placed by a program; the desktop chooses.
- The history chart also draws the iGPU and SSD temperatures; the Temperatures card (and the mini window) shows all three as color-matched values with small gauges.
- Mini window: just the history chart and the heat bars in a small frameless window (`--mini` to start in it): drag it from anywhere that is not a button; it has pin (always on top), full window and close buttons.
- Settings page: update-check frequency (never, daily, weekly, monthly) with "Check now", closing the window keeps the app in the tray or quits,
  always on top, tray at login. Stored per user in `~/.config/mechgui/settings.json`.
- Update check against GitHub's public "latest release" page (`mattcarvercom/mechctl`); shows an "Update available" card with a link to the release.
  Nothing is downloaded or installed by the window.
- History chart range of 2, 5, 10 or 15 minutes (kept for 15 either way), with time ticks that follow the range.
- Round icon buttons (mini window, settings, About) with tooltips replace the footer link; the header's long name is bold.
- Buttons instead of commands: install the `acpi_call` module (Arch and Debian families), restart the service from the About page, turn the tray's
  system-wide start at login off, and "Copy" buttons wherever a command or log is shown instead.
- First-run and health screen in the window: when the background service is not installed, not running, failed, or missing its `acpi_call`
  kernel module, the window says so in plain words (with the install hint for the distribution) and offers a button that turns it on or restarts it
  through the desktop's password dialog (`pkexec`). A daemon of a different version gets an "Update almost finished" card with a restart button.
  The tray menu shows a "Background service not running" entry that opens it.
- About page: "Startup" switch for starting the tray at login (shown only when the tray's user service exists).
- A warning when this laptop's board is not the tested one.
- Developer flags `--demo-setup STATE` and `--demo-board NAME` render those screens for screenshots without touching the system.
- Changing a window's size from code left it stretched on Wayland (the renderer kept the old size while the compositor squashed the picture): going
  to Settings or About, and opening Settings afterwards, drew everything distorted. A screen that needs a different size now opens in a new window of
  that size. The tray-at-login state and the service log are read before a window opens, so a page no longer changes size right after it appears.
- "Always on top" now works on Wayland desktops too. Wayland does not let a program ask for it, so while it is on mechgui runs through XWayland (X11 compatibility) and returns to native Wayland when it is off. Where there is no XWayland the setting is shown as not available instead of doing nothing. The chart history is carried across that restart. Turning it off takes effect at once, and mechgui goes back to normal at its next start.
- The board check compared the DMI board name with `X4HP4NAL`; the firmware reports `WUJIE Series-X4HP4NAL`. The `.deb`/`.rpm` post-install script would
  have declined to enable the service on the tested laptop. (Present in the 0.1.1 tag; no package from it was published.)

## [0.1.1] - 2026-12-21

### Added
- Packaging prepared for GitHub releases: `.deb` and `.rpm` (`scripts/package.sh`, nfpm), AUR `PKGBUILD`s for `mechctl` and `mechctl-bin`
  (`packaging/arch`, `scripts/aur-update.sh`), release workflow builds and attaches them with `SHA256SUMS`. Packages install under `/usr`, ship a
  `modules-load.d` entry for `acpi_call`, and only enable the service on board `X4HP4NAL`.

### Fixed
- `mechctl.service` did not start at boot: it is ordered after power-profiles-daemon, which is
  itself after `multi-user.target`, so installing it into `multi-user.target` made an ordering
  cycle and systemd deleted the start job. It is now wanted by `graphical.target`.

## [0.1.0] - 2026-12-20

First release of MechRevo Control (Mechanical Revolution Control), developed and run on a Mechrevo Wujie 14XA (board X4HP4NAL, BIOS N.1.10MRO18).

### Added
- `mechctl` daemon and CLI: power profile (through power-profiles-daemon), fan profile (Auto / Max), battery charge limit (Off / 60 / 70 / 80 / 90 %).
- Real RPM for both fans from the EC tachometer registers, read through `acpi_call` with no EC interrupt cost.
- `mechgui`: tray icon (letter = fan profile, colour and 1-3 pips = power profile) and a themed window with live RPM, a two-minute history chart with RPM, temperature and time axes, and an About page.
- Fail-safes: fans and charge gate are returned to the EC on any daemon exit, before suspend, and after errors; the fan profile never persists across restarts.
- Version string in `--version`, the window footer, the About page and the daemon log; the GUI flags a daemon that is a different build.
- Application icon (a fan on the accent tile) with a desktop entry, so the dock and launcher show it; a second `mechgui` shows the running window instead of starting another; `--help` and `--version`.
- Build, check and packaging scripts; CI and release workflows for GitHub Actions.
