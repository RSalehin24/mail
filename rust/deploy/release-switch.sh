#!/bin/sh
# Runs on the server as root. Installs a staged binary as a new release (after `--version` and
# `check-config` pass), flips `current`,
# restarts the service and undoes the switch if the service does not stay healthy.
# `previous` (the rollback target) changes only after a healthy switch, and neither it nor
# `current` is ever deleted.
# usage: release-switch.sh VERSION STAGED_BINARY EXPECTED_SHA256
set -eu
umask 022

ROOT="${MAILADMIN_ROOT:-/opt/mailadmin}"
SYSTEMCTL="${MAILADMIN_SYSTEMCTL:-systemctl}"
HEALTH_SECONDS="${MAILADMIN_HEALTH_SECONDS:-15}"
CONFIG="${MAILADMIN_CONFIG:-/etc/mailadmin/config.toml}"
SECRETS="${MAILADMIN_SECRETS:-/etc/mailadmin/secrets.toml}"
KEEP_RELEASES=3

version="${1:?version}"
staged="${2:?staged binary}"
expected_sha="${3:?sha256}"

case "$version" in
  *[!A-Za-z0-9._-]* | "" | .*) echo "invalid version: $version" >&2; exit 2 ;;
esac

actual_sha="$(sha256sum "$staged" | cut -d' ' -f1)"
if [ "$actual_sha" != "$expected_sha" ]; then
  echo "checksum mismatch: expected $expected_sha, got $actual_sha" >&2
  exit 1
fi

release_dir="$ROOT/releases/$version"
if [ -e "$release_dir" ]; then
  echo "version $version already exists; use a new version name" >&2
  exit 1
fi

point_current_at() {
  ln -sfn "$1" "$ROOT/current.new"
  mv -T "$ROOT/current.new" "$ROOT/current"
}

# `is-active` alone passes a crash loop between restarts, so the process must also keep the
# same PID and restart count for the whole window.
service_state() {
  "$SYSTEMCTL" is-active --quiet mailadmin || return 1
  "$SYSTEMCTL" show mailadmin --property=MainPID --property=NRestarts
}
stays_healthy() {
  sleep 1
  first="$(service_state)" || return 1
  sleep "$HEALTH_SECONDS"
  second="$(service_state)" || return 1
  [ "$first" = "$second" ]
}

mkdir -p "$release_dir"
install -m 0755 "$staged" "$release_dir/mailadmin"
if ! "$release_dir/mailadmin" --version >/dev/null; then
  rm -rf "$release_dir"
  echo "the new binary does not run; nothing changed" >&2
  exit 1
fi
# The new binary must accept the live configuration before it is switched to.
if ! "$release_dir/mailadmin" check-config --config "$CONFIG" --secrets "$SECRETS" >&2; then
  rm -rf "$release_dir"
  echo "the new binary refuses the configuration; nothing changed" >&2
  exit 1
fi

previous="$(readlink "$ROOT/current" 2>/dev/null || true)"
point_current_at "$release_dir"
"$SYSTEMCTL" restart mailadmin || true

if ! stays_healthy; then
  if [ -n "$previous" ]; then
    echo "service did not stay healthy; switching back to $previous" >&2
    point_current_at "$previous"
    "$SYSTEMCTL" restart mailadmin || true
  else
    echo "first release did not stay healthy; stopping the service" >&2
    "$SYSTEMCTL" stop mailadmin || true
    rm -f "$ROOT/current"
  fi
  rm -rf "$release_dir"
  exit 1
fi

[ -n "$previous" ] && printf '%s\n' "$previous" > "$ROOT/previous"

# Keep the newest releases, never touching the running one or the rollback target.
rollback_target="$(cat "$ROOT/previous" 2>/dev/null || true)"
ls -1dt "$ROOT"/releases/* | tail -n +"$((KEEP_RELEASES + 1))" | while read -r old; do
  [ "$old" = "$release_dir" ] || [ "$old" = "$rollback_target" ] || rm -rf "$old"
done
echo "deployed $version"
