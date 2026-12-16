#!/bin/sh
# Drops hzksh from /etc/shells on removal. During an upgrade the new binary
# is already in place, so the entry stays.
set -e
shell=/usr/bin/hzksh
[ -e "$shell" ] && exit 0
if command -v remove-shell >/dev/null 2>&1; then
    remove-shell "$shell"
elif [ -f /etc/shells ]; then
    sed -i "\|^$shell\$|d" /etc/shells
fi
