#!/bin/sh
# The dashboard with fake data for the owner's own Chrome (D-225): https://localhost:8765.
# A private user and mount namespace gives the fixture its own /etc/hosts, where
# smtp-relay.brevo.com is this machine and nothing else resolves; no fake listens on 587, so
# relay tests fail and nothing reaches Brevo. The network is shared so the browser can connect.
set -eu
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
PRIVATE="$(mktemp -d)"
trap 'rm -rf "$PRIVATE"' EXIT
printf '127.0.0.1 localhost smtp-relay.brevo.com\n::1 localhost\n' > "$PRIVATE/hosts"
printf 'hosts: files\n' > "$PRIVATE/nsswitch.conf"
cd "$ROOT"
unshare --user --map-root-user --mount sh -c '
  set -eu
  mount --bind "$1/hosts" /etc/hosts
  mount --bind "$1/nsswitch.conf" /etc/nsswitch.conf
  exec rust/target/debug/examples/ui_fixture --preview
' preview "$PRIVATE"
