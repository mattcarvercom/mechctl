#!/bin/sh
# deb: $1 = configure; rpm: $1 = number of installed instances (1 first install, 2 upgrade).
# Only touches the system when it is the tested board: the daemon writes EC registers, which differ between models.
set -e
systemctl daemon-reload >/dev/null 2>&1 || true
board=$(cat /sys/class/dmi/id/board_name 2>/dev/null || true)
if [ "$board" != "WUJIE Series-X4HP4NAL" ]; then
    echo "mechctl: board '$board' is not the tested one (WUJIE Series-X4HP4NAL); the service was NOT enabled." >&2
    echo "mechctl: to try it anyway: systemctl enable --now mechctl && systemctl --global enable mechgui" >&2
    exit 0
fi
if [ -d /run/systemd/system ]; then
    systemctl enable mechctl.service >/dev/null 2>&1 || true
    # restart on upgrade so the daemon matches the new binary; a first install just starts it
    systemctl restart mechctl.service >/dev/null 2>&1 || true
fi
systemctl --global enable mechgui.service >/dev/null 2>&1 || true
exit 0
