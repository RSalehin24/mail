#!/bin/sh
# Runs the browser checks with no network (D-222): a private user, mount and network namespace
# with only loopback, where name lookups use a private /etc/hosts that points
# smtp-relay.brevo.com at the UI fixture's fake Brevo. Nothing in the run can reach the internet.
set -eu
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
PRIVATE="$(mktemp -d)"
trap 'rm -rf "$PRIVATE"' EXIT
printf '127.0.0.1 localhost smtp-relay.brevo.com\n::1 localhost\n' > "$PRIVATE/hosts"
# Files only: systemd-resolved answers over a local socket that also works inside the namespace.
printf 'hosts: files\n' > "$PRIVATE/nsswitch.conf"
cd "$ROOT"
exec unshare --user --map-root-user --mount --net sh -c '
  set -eu
  ip link set lo up
  mount --bind "$1/hosts" /etc/hosts
  mount --bind "$1/nsswitch.conf" /etc/nsswitch.conf
  exec node tools/check_browser.mjs
' sandbox "$PRIVATE"
