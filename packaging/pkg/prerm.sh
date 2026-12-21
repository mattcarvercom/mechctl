#!/bin/sh
# deb: $1 = remove|upgrade; rpm: $1 = instances left after this one (0 = erase, 1 = upgrade).
# Never stop or disable on upgrade. On removal the unit's ExecStopPost hands the fans and charge gate back to the EC.
case "$1" in
    remove|0)
        if [ -d /run/systemd/system ]; then
            systemctl disable --now mechctl.service >/dev/null 2>&1 || true
        fi
        systemctl --global disable mechgui.service >/dev/null 2>&1 || true
        ;;
esac
exit 0
