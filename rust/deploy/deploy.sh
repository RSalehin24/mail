#!/bin/sh
# Runs on the workstation. Uploads a built binary and switches the server to it.
# usage: deploy.sh VERSION BINARY    (host from MAILADMIN_HOST, default deployer@mail.rsalehin24.me)
set -eu

HOST="${MAILADMIN_HOST:-deployer@mail.rsalehin24.me}"
SSH_OPTIONS="${MAILADMIN_SSH_OPTIONS:--o BatchMode=yes}"
HERE="$(cd "$(dirname "$0")" && pwd)"
STAGED_NAME="mailadmin.staged"

version="${1:?version}"
binary="${2:?binary}"
# The version goes into a remote shell command, so it is checked here as well as on the server.
case "$version" in
  *[!A-Za-z0-9._-]* | "" | .*) echo "invalid version: $version" >&2; exit 2 ;;
esac
[ -f "$binary" ] || { echo "no such binary: $binary" >&2; exit 2; }
sha="$(sha256sum "$binary" | cut -d' ' -f1)"

# A private directory on the server, so nothing in a shared /tmp can be swapped under us.
# shellcheck disable=SC2086
remote_dir="$(ssh $SSH_OPTIONS "$HOST" 'mktemp -d')"
case "$remote_dir" in
  /tmp/*[!A-Za-z0-9./_-]* | "") echo "unexpected remote directory" >&2; exit 1 ;;
  /tmp/*) ;;
  *) echo "unexpected remote directory" >&2; exit 1 ;;
esac

# shellcheck disable=SC2086
scp $SSH_OPTIONS "$binary" "$HOST:$remote_dir/$STAGED_NAME"
# shellcheck disable=SC2086
scp $SSH_OPTIONS "$HERE/release-switch.sh" "$HOST:$remote_dir/release-switch.sh"
# shellcheck disable=SC2086
ssh $SSH_OPTIONS "$HOST" "sudo sh '$remote_dir/release-switch.sh' '$version' '$remote_dir/$STAGED_NAME' '$sha'; status=\$?; rm -rf '$remote_dir'; exit \$status"
