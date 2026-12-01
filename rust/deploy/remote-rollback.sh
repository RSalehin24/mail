#!/bin/sh
# Runs on the workstation: executes rollback.sh on the server.
set -eu

HOST="${MAILADMIN_HOST:-deployer@mail.rsalehin24.me}"
SSH_OPTIONS="${MAILADMIN_SSH_OPTIONS:--o BatchMode=yes}"
HERE="$(cd "$(dirname "$0")" && pwd)"

# shellcheck disable=SC2086
ssh $SSH_OPTIONS "$HOST" 'sudo sh -s' < "$HERE/rollback.sh"
