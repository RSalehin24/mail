#!/bin/sh
# Runs on the server as root. Points `current` back at the previous release and restarts.
set -eu

ROOT="${MAILADMIN_ROOT:-/opt/mailadmin}"
SYSTEMCTL="${MAILADMIN_SYSTEMCTL:-systemctl}"

[ -f "$ROOT/previous" ] || { echo "no previous release recorded" >&2; exit 1; }
previous="$(cat "$ROOT/previous")"
[ -x "$previous/mailadmin" ] || { echo "previous release is missing: $previous" >&2; exit 1; }

current="$(readlink "$ROOT/current")"
ln -sfn "$previous" "$ROOT/current.new"
mv -T "$ROOT/current.new" "$ROOT/current"
printf '%s\n' "$current" > "$ROOT/previous"
"$SYSTEMCTL" restart mailadmin
echo "rolled back to $previous"
