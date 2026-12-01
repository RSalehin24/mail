#!/bin/sh
# Fuzz one parser with cargo-fuzz in a pinned nightly container (workstation only, D-153).
# Usage: fuzz.sh TARGET [SECONDS]   (default 1800, the stage-gate run of 06-TEST-STRATEGY)
# The growing corpus and any crash input stay under rust/target/fuzz/ (ignored by git);
# rust/fuzz/seeds/ holds the checked-in starting inputs.
set -eu
IMAGE="rustlang/rust:nightly@sha256:15b90685d4a55da035d8177aea091b6c85cbb1a7a1a7d08f922e88aca40854c0"
CARGO_FUZZ_VERSION="0.13.2"
TARGET="${1:?usage: fuzz.sh TARGET [SECONDS]}"
SECONDS_TO_RUN="${2:-1800}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
mkdir -p "$ROOT/target/fuzz/cargo-home" "$ROOT/target/fuzz/corpus/$TARGET" \
  "$ROOT/target/fuzz/artifacts/$TARGET"
docker run --rm \
  --user "$(id -u):$(id -g)" \
  --env CARGO_HOME=/work/target/fuzz/cargo-home \
  --env CARGO_TARGET_DIR=/work/target/fuzz/build \
  --env HOME=/tmp \
  --env RUSTUP_TOOLCHAIN=nightly \
  --env TARGET="$TARGET" \
  --env SECONDS_TO_RUN="$SECONDS_TO_RUN" \
  --env CARGO_FUZZ_VERSION="$CARGO_FUZZ_VERSION" \
  --volume "$ROOT:/work" \
  --workdir /work/fuzz \
  "$IMAGE" \
  sh -euc '
    export PATH="$CARGO_HOME/bin:$PATH"
    cargo fuzz --version 2>/dev/null | grep -q "$CARGO_FUZZ_VERSION" ||
      cargo install cargo-fuzz --version "$CARGO_FUZZ_VERSION" --locked
    cargo fuzz run "$TARGET" \
      "/work/target/fuzz/corpus/$TARGET" "/work/fuzz/seeds/$TARGET" -- \
      -max_total_time="$SECONDS_TO_RUN" -max_len=8192 -timeout=10 -rss_limit_mb=1024 \
      -artifact_prefix="/work/target/fuzz/artifacts/$TARGET/"
  '
