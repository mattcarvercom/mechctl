#!/bin/sh
# Install and enable mechctl (system daemon) and mechgui (user tray).
# From a source checkout it builds first; from a release tarball (which has bin/) it installs the prebuilt binaries.
# Usage: packaging/install.sh [--uninstall | --system-only]
#   --system-only  only what needs root (binaries, units, launcher entry, icons) and no per-user files or services.
#                  The window's "Install update" runs this as root through pkexec, where $HOME is not the user's.
set -eu
# pkexec (the window's updater) starts with a bare PATH that lacks /usr/local/bin
PATH="/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:$PATH"
export PATH
cd "$(dirname "$0")/.."

# as root already (the in-app updater, or a root shell) there is no sudo to call, and it may not be installed
if [ "$(id -u)" -eq 0 ]; then SUDO=""; else SUDO="sudo"; fi
SYSTEM_ONLY=0
[ "${1:-}" = "--system-only" ] && SYSTEM_ONLY=1

if [ "${1:-}" = "--uninstall" ]; then
    systemctl --user disable --now mechgui.service 2>/dev/null || true
    $SUDO systemctl disable --now mechctl.service 2>/dev/null || true
    # the service's ExecStopPost already did this; belt and braces
    $SUDO /usr/local/bin/mechctl fan-auto 2>/dev/null || true
    $SUDO /usr/local/bin/mechctl charge-restore 2>/dev/null || true
    $SUDO rm -f /usr/share/applications/mechgui.desktop
    (cd packaging/icons && find hicolor -type f) | while read -r f; do $SUDO rm -f "/usr/share/icons/$f"; done
    $SUDO gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor 2>/dev/null || true
    $SUDO rm -f /etc/systemd/system/mechctl.service /usr/local/bin/mechctl /usr/local/bin/mechgui /usr/lib/systemd/system-sleep/mechctl
    rm -f "$HOME/.config/systemd/user/mechgui.service"
    $SUDO systemctl daemon-reload
    systemctl --user daemon-reload
    echo "removed. /etc/mechctl and /var/lib/mechctl were left in place."
    exit 0
fi

if [ -x bin/mechctl ] && [ -x bin/mechgui ]; then
    BIN=bin
else
    cargo build --release --locked
    BIN=target/release
fi
$SUDO install -m 755 "$BIN/mechctl" "$BIN/mechgui" /usr/local/bin/
$SUDO install -m 644 packaging/mechctl.service /etc/systemd/system/mechctl.service
# application launcher entry and icons (the dock icon comes from these, matched by the window's app id)
$SUDO install -D -m 644 packaging/mechgui.desktop /usr/share/applications/mechgui.desktop
(cd packaging/icons && find hicolor -type f) | while read -r f; do
    $SUDO install -D -m 644 "packaging/icons/$f" "/usr/share/icons/$f"
done
$SUDO gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor 2>/dev/null || true
$SUDO update-desktop-database -q /usr/share/applications 2>/dev/null || true
$SUDO install -D -m 755 packaging/mechctl-sleep.sh /usr/lib/systemd/system-sleep/mechctl
if [ "$SYSTEM_ONLY" -eq 0 ]; then
    install -Dm 644 packaging/mechgui.service "$HOME/.config/systemd/user/mechgui.service"
fi
$SUDO systemctl daemon-reload
[ "$SYSTEM_ONLY" -eq 0 ] && systemctl --user daemon-reload
$SUDO systemctl enable mechctl.service
$SUDO systemctl restart mechctl.service
if [ "$SYSTEM_ONLY" -eq 0 ]; then
    systemctl --user enable mechgui.service
    systemctl --user restart mechgui.service
fi
sleep 2
systemctl is-active mechctl.service
[ "$SYSTEM_ONLY" -eq 0 ] && systemctl --user is-active mechgui.service
/usr/local/bin/mechctl status
/usr/local/bin/mechctl --version
exit 0
