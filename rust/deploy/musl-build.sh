#!/bin/sh
# Static musl release build in a pinned builder container (workstation only, never on the server).
# The image is the official Rust Alpine image pinned by digest (stage R0, D-148); update the digest
# only together with docs/plan/05-DEPENDENCIES.md and a DECISIONS entry.
set -eu
IMAGE="rust:1.100.1-alpine@sha256:1516edc7c08f794dd10cb88f2d23e07d1b95867cd381c1c2178030918166d391"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
mkdir -p "$ROOT/target/cargo-home"
docker run --rm \
  --user "$(id -u):$(id -g)" \
  --env CARGO_HOME=/work/target/cargo-home \
  --env RUSTUP_TOOLCHAIN=1.100.1-x86_64-unknown-linux-musl \
  --env CARGO_TARGET_DIR=/work/target/musl \
  --volume "$ROOT:/work" \
  --workdir /work \
  "$IMAGE" \
  cargo build --release --locked --target x86_64-unknown-linux-musl --bin mailadmin
BIN="$ROOT/target/musl/x86_64-unknown-linux-musl/release/mailadmin"
ls -l "$BIN"
sha256sum "$BIN"
