#!/bin/sh
# Lists hzksh in /etc/shells so `chsh -s /usr/bin/hzksh` accepts it.
set -e
shell=/usr/bin/hzksh
if command -v add-shell >/dev/null 2>&1; then
    add-shell "$shell"
elif ! grep -qx "$shell" /etc/shells 2>/dev/null; then
    echo "$shell" >> /etc/shells
fi
