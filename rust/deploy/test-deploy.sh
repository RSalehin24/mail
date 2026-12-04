#!/bin/sh
# Tests release-switch.sh, rollback.sh, deploy.sh and remote-rollback.sh in a temporary root
# with a fake systemctl, ssh and scp.
set -eu
HERE="$(cd "$(dirname "$0")" && pwd)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
export MAILADMIN_HEALTH_SECONDS=0
mkdir -p "$WORK/bin"

# Fake systemctl: records calls. "$WORK/down" makes is-active fail; "$WORK/looping" makes the
# PID change on every query, like a service that keeps restarting.
cat > "$WORK/bin/systemctl" <<FAKE
#!/bin/sh
echo "\$@" >> "$WORK/calls"
[ "\$1" = "is-active" ] && [ -e "$WORK/down" ] && exit 3
if [ "\$1" = "show" ]; then
  if [ -e "$WORK/looping" ]; then echo x >> "$WORK/pids"; echo "MainPID=\$(wc -l < "$WORK/pids")"
  else echo "MainPID=100"; fi
fi
exit 0
FAKE
chmod +x "$WORK/bin/systemctl"
export MAILADMIN_SYSTEMCTL="$WORK/bin/systemctl"

make_binary() { # name, version text
  printf '#!/bin/sh\n[ "$1" = "--version" ] && echo "%s"\nexit 0\n' "$2" > "$WORK/$1"
  chmod +x "$WORK/$1"
  sha256sum "$WORK/$1" | cut -d' ' -f1
}
fail() { echo "FAIL: $1" >&2; exit 1; }
fresh_root() { export MAILADMIN_ROOT="$WORK/$1"; mkdir -p "$MAILADMIN_ROOT"; rm -f "$WORK/down" "$WORK/looping" "$WORK/calls"; }
current_version() { basename "$(readlink "$MAILADMIN_ROOT/current")"; }
previous_version() { basename "$(cat "$MAILADMIN_ROOT/previous")"; }
release() { sh "$HERE/release-switch.sh" "$1" "$WORK/$2" "$(sha256sum "$WORK/$2" | cut -d' ' -f1)" >/dev/null 2>&1; }

sha1="$(make_binary bin1 one)"
sha2="$(make_binary bin2 two)"
printf '#!/bin/sh\nexit 1\n' > "$WORK/broken"; chmod +x "$WORK/broken"

fresh_root basics
release v1 bin1; [ "$(current_version)" = v1 ] || fail "first deploy should point at v1"
release v2 bin2; [ "$(current_version)" = v2 ] || fail "second deploy should point at v2"
sh "$HERE/rollback.sh" >/dev/null; [ "$(current_version)" = v1 ] || fail "rollback should return to v1"
sh "$HERE/rollback.sh" >/dev/null; [ "$(current_version)" = v2 ] || fail "second rollback returns to v2"
if sh "$HERE/release-switch.sh" v3 "$WORK/bin2" "$sha1" >/dev/null 2>&1; then fail "wrong checksum accepted"; fi
if sh "$HERE/release-switch.sh" "../evil" "$WORK/bin2" "$sha2" >/dev/null 2>&1; then fail "path-like version accepted"; fi
[ "$(current_version)" = v2 ] || fail "a refused deploy must not move current"

# Redeploying a version must not overwrite the installed binary or lose the rollback target.
if release v2 bin1; then fail "an existing version must be refused"; fi
cmp -s "$MAILADMIN_ROOT/current/mailadmin" "$WORK/bin2" || fail "the running binary was overwritten"
[ "$(previous_version)" = v1 ] || fail "rollback target lost by a refused redeploy"

# A failed deploy leaves current and previous exactly as they were, and no release behind.
touch "$WORK/down"
if release v3 bin1; then fail "an unhealthy service must make the deploy fail"; fi
rm -f "$WORK/down"
[ "$(current_version)" = v2 ] || fail "an unhealthy deploy must switch back to v2"
[ "$(previous_version)" = v1 ] || fail "an unhealthy deploy must keep the rollback target"
[ ! -e "$MAILADMIN_ROOT/releases/v3" ] || fail "a failed release must be removed"

# A crash loop looks active at each sample; the changing PID must fail it.
touch "$WORK/looping"
if release v4 bin1; then fail "a crash-looping service must make the deploy fail"; fi
rm -f "$WORK/looping"
[ "$(current_version)" = v2 ] || fail "a crash loop must switch back"

if release v5 broken; then fail "a binary that does not run must be refused"; fi
[ ! -e "$MAILADMIN_ROOT/releases/v5" ] || fail "a broken binary must not stay installed"
# A binary that runs but refuses the live configuration is never switched to.
printf '#!/bin/sh\n[ "$1" = "--version" ] && exit 0\n[ "$1" = "check-config" ] && exit 1\nexit 0\n' > "$WORK/refuses"; chmod +x "$WORK/refuses"
if release v6 refuses; then fail "a binary that refuses the configuration must be refused"; fi
[ ! -e "$MAILADMIN_ROOT/releases/v6" ] || fail "a refused release must not stay installed"
[ "$(current_version)" = v2 ] || fail "a refused configuration must leave current alone"

fresh_root first
touch "$WORK/down"
if release v1 bin1; then fail "an unhealthy first deploy must fail"; fi
[ ! -e "$MAILADMIN_ROOT/current" ] || fail "an unhealthy first deploy must not stay current"
grep -q '^stop mailadmin' "$WORK/calls" || fail "an unhealthy first deploy must stop the service"

# Pruning keeps three releases and always the rollback target, however old its directory is.
fresh_root prune
for v in v1 v2 v3; do release "$v" bin1; done
sh "$HERE/rollback.sh" >/dev/null && sh "$HERE/rollback.sh" >/dev/null
for v in v1 v2 v3; do touch -d "2026-01-0${v#v}" "$MAILADMIN_ROOT/releases/$v"; done
printf '%s\n' "$MAILADMIN_ROOT/releases/v1" > "$MAILADMIN_ROOT/previous"
ln -sfn "$MAILADMIN_ROOT/releases/v1" "$MAILADMIN_ROOT/current"
release v4 bin2; release v5 bin2
[ -x "$MAILADMIN_ROOT/releases/$(previous_version)/mailadmin" ] || fail "rollback target was pruned"
[ "$(ls -1 "$MAILADMIN_ROOT/releases" | wc -l)" -le 4 ] || fail "old releases must be pruned"
[ "$(current_version)" = v5 ] || fail "latest deploy should be current"

# Restrictive umask must not leave releases unreadable for the service user.
fresh_root umask
( umask 077; release v1 bin1 )
[ "$(stat -c %a "$MAILADMIN_ROOT/releases/v1")" = 755 ] || fail "release directory must be world-readable"

# deploy.sh and remote-rollback.sh with fake ssh and scp that run everything locally.
fresh_root remote
cat > "$WORK/bin/ssh" <<'FAKE'
#!/bin/sh
for last; do :; done
PATH="$FAKE_BIN:$PATH" exec sh -c "$last"
FAKE
cat > "$WORK/bin/scp" <<'FAKE'
#!/bin/sh
while [ "$#" -gt 2 ]; do shift; done
exec cp "$1" "${2#*:}"
FAKE
printf '#!/bin/sh\nexec "$@"\n' > "$WORK/bin/sudo"
chmod +x "$WORK/bin/ssh" "$WORK/bin/scp" "$WORK/bin/sudo"
export FAKE_BIN="$WORK/bin" MAILADMIN_HOST=fake.invalid
mkdir -p "$WORK/dir with space"; cp "$WORK/bin1" "$WORK/dir with space/mail admin"
PATH="$WORK/bin:$PATH" sh "$HERE/deploy.sh" v1 "$WORK/dir with space/mail admin" >/dev/null || fail "deploy.sh failed"
PATH="$WORK/bin:$PATH" sh "$HERE/deploy.sh" v2 "$WORK/bin2" >/dev/null || fail "second deploy.sh failed"
PATH="$WORK/bin:$PATH" sh "$HERE/remote-rollback.sh" >/dev/null || fail "remote rollback failed"
[ "$(current_version)" = v1 ] || fail "remote rollback should return to v1"
if PATH="$WORK/bin:$PATH" sh "$HERE/deploy.sh" "x'; touch $WORK/injected; '" "$WORK/bin1" >/dev/null 2>&1; then
  fail "a hostile version must be refused"
fi
[ ! -e "$WORK/injected" ] || fail "shell injection through the version"

echo "deploy tests passed"
