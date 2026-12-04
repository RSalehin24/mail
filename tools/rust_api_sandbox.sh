#!/bin/sh
# Runs the old API suites' black-box ports against the Rust dashboard (7.14) with no network:
# the pattern of tools/browser_sandbox.sh (D-222), plus a private build directory and a copy of
# the UI so a parallel `make browser`, `make preview` or `make ui` is neither disturbed nor
# disturbs this run. Each test starts its own `ui_fixture` (tests/rust_fixture_support.py).
set -eu
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
PRIVATE="$(mktemp -d)"
trap 'rm -rf "$PRIVATE"' EXIT
printf '127.0.0.1 localhost smtp-relay.brevo.com\n::1 localhost\n' > "$PRIVATE/hosts"
printf 'hosts: files\n' > "$PRIVATE/nsswitch.conf"
mkdir "$PRIVATE/build"
cp -R "$ROOT/frontend/dist" "$PRIVATE/dist"
cd "$ROOT"
exec unshare --user --map-root-user --mount --net sh -c '
  set -eu
  ip link set lo up
  mount --bind "$1/hosts" /etc/hosts
  mount --bind "$1/nsswitch.conf" /etc/nsswitch.conf
  mount --bind "$1/build" build
  mount --bind "$1/dist" frontend/dist
  shift
  PYTHONDONTWRITEBYTECODE=1 exec "$@"
' sandbox "$PRIVATE" "${PYTHON:-.venv/bin/python}" -m unittest discover -s tests/rust_api "$@"
