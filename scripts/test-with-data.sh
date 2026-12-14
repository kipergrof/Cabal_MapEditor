#!/usr/bin/env sh
# Runs the whole test suite against your own game files.
# Usage: scripts/test-with-data.sh <client Data folder> [original .map samples folder] [texture library folder]
set -e
[ -n "$1" ] || { echo "usage: $0 <client Data folder> [samples folder] [texture library]" >&2; exit 2; }
cd "$(dirname "$0")/.."
export CABAL_DATA="$1"
[ -n "$2" ] && export CABAL_MAP_SAMPLES="$2"
[ -n "$3" ] && export CABAL_MAP_TEXTURES="$3"
cargo build --release --jobs 8
cargo test --release --jobs 8 --workspace
