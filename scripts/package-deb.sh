#!/usr/bin/env bash
# Builds target/debian/orbit-tape_<version>-1_amd64.deb with cargo-deb.
set -euo pipefail
cd "$(dirname "$0")/.."

if ! command -v cargo-deb >/dev/null 2>&1; then
    cargo install --locked cargo-deb
fi

cargo build --release --locked -p orbit-tape -p orbit-tape-indicator-engine --bins
# The panel applet in a build of its own, so libcosmic's feature choices
# for crates it shares with the app stay out of the app.
cargo build --release --locked -p orbit-tape-applet
cargo deb --no-build --locked "$@"
