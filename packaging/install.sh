#!/bin/sh
# Install and enable mechctl (system daemon) and mechgui (user tray).
# From a source checkout it builds first; from a release tarball (which has bin/) it installs the prebuilt binaries.
# Usage: packaging/install.sh [--uninstall]
set -eu
cd "$(dirname "$0")/.."

if [ "${1:-}" = "--uninstall" ]; then
    systemctl --user disable --now mechgui.service 2>/dev/null || true
    sudo systemctl disable --now mechctl.service 2>/dev/null || true
    # the service's ExecStopPost already did this; belt and braces
    sudo /usr/local/bin/mechctl fan-auto 2>/dev/null || true
    sudo /usr/local/bin/mechctl charge-restore 2>/dev/null || true
    sudo rm -f /usr/share/applications/mechgui.desktop
    (cd packaging/icons && find hicolor -type f) | while read -r f; do sudo rm -f "/usr/share/icons/$f"; done
    sudo gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor 2>/dev/null || true
    sudo rm -f /etc/systemd/system/mechctl.service /usr/local/bin/mechctl /usr/local/bin/mechgui /usr/lib/systemd/system-sleep/mechctl
    rm -f "$HOME/.config/systemd/user/mechgui.service"
    sudo systemctl daemon-reload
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
sudo install -m 755 "$BIN/mechctl" "$BIN/mechgui" /usr/local/bin/
sudo install -m 644 packaging/mechctl.service /etc/systemd/system/mechctl.service
# application launcher entry and icons (the dock icon comes from these, matched by the window's app id)
sudo install -D -m 644 packaging/mechgui.desktop /usr/share/applications/mechgui.desktop
(cd packaging/icons && find hicolor -type f) | while read -r f; do
    sudo install -D -m 644 "packaging/icons/$f" "/usr/share/icons/$f"
done
sudo gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor 2>/dev/null || true
sudo update-desktop-database -q /usr/share/applications 2>/dev/null || true
sudo install -D -m 755 packaging/mechctl-sleep.sh /usr/lib/systemd/system-sleep/mechctl
install -Dm 644 packaging/mechgui.service "$HOME/.config/systemd/user/mechgui.service"
sudo systemctl daemon-reload
systemctl --user daemon-reload
sudo systemctl enable mechctl.service
sudo systemctl restart mechctl.service
systemctl --user enable mechgui.service
systemctl --user restart mechgui.service
sleep 2
systemctl is-active mechctl.service
systemctl --user is-active mechgui.service
mechctl status
mechctl --version
