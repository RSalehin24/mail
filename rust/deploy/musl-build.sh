#!/bin/sh
# Static musl release build in a pinned builder container (workstation only, never on the server).
# The image is the official Rust Alpine image pinned by digest (stage R0, D-148); update the digest
# only together with docs/plan/05-DEPENDENCIES.md and a DECISIONS entry.
set -eu
IMAGE="rust:1.100.1-alpine@sha256:1516edc7c08f794dd10cb88f2d23e07d1b95867cd381c1c2178030918166d391"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
# The web UI is embedded at build time (crates/mailadmin/build.rs); a release must carry it.
UI="$(cd "$ROOT/../frontend" && pwd)/dist"
if [ ! -f "$UI/index.html" ]; then
  echo "no built UI in $UI: run 'make ui' first" >&2
  exit 1
fi
mkdir -p "$ROOT/target/cargo-home"
docker run --rm \
  --user "$(id -u):$(id -g)" \
  --env CARGO_HOME=/work/target/cargo-home \
  --env RUSTUP_TOOLCHAIN=1.100.1-x86_64-unknown-linux-musl \
  --env CARGO_TARGET_DIR=/work/target/musl \
  --volume "$ROOT:/work" \
  --volume "$UI:/ui:ro" \
  --env MAILADMIN_UI_DIR=/ui \
  --workdir /work \
  "$IMAGE" \
  cargo build --release --locked --target x86_64-unknown-linux-musl --bin mailadmin
BIN="$ROOT/target/musl/x86_64-unknown-linux-musl/release/mailadmin"
ls -l "$BIN"
sha256sum "$BIN"
"$BIN" --print-assets
