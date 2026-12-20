#!/bin/sh
# systemd-sleep hook: release the battery charge gate before suspend/hibernate.
# The daemon re-engages it within ~10 s of resume (and re-applies Max if it was on).
case "$1" in pre) /usr/local/bin/mechctl charge-restore >/dev/null 2>&1 ;; esac
exit 0
