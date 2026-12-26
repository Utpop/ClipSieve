#!/usr/bin/env bash
# Builds the release package: a portable folder, zipped, dropped in EXE/.
#
# The application itself is one executable. ffmpeg, ONNX Runtime and the DINOv2 weights
# are NOT bundled: they are large, separately licensed and separately updated, and the
# settings page downloads and configures each one on demand. A user who unpacks the zip
# and double clicks ClipSieve.exe gets a working window; scanning becomes available as
# soon as "FFmpeg 下载并配置" is clicked in 设置.
#
# Layout of the package:
#
#   ClipSieve-<version>/ClipSieve.exe      the whole application
#   ClipSieve-<version>/使用说明.txt        first-run notes
#   ClipSieve-<version>/clipsieve.toml     (written next to the exe on first run)
#
# Usage: scripts/package.sh [version]
set -euo pipefail

# The default tracks the workspace version; pass a version to override it.
VERSION="${1:-0.3.31}"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET="${CARGO_TARGET_DIR:-C:/cs-target}"
OUT="$ROOT/EXE"
STAGE="$OUT/ClipSieve-$VERSION"

export CARGO_TARGET_DIR="$TARGET"
# Static CRT: the resulting exe does not need the Visual C++ redistributable.
export RUSTFLAGS="${RUSTFLAGS:-} -C target-feature=+crt-static"

echo "== building release =="
cargo build --release -p cs-gui --manifest-path "$ROOT/Cargo.toml"

EXE="$TARGET/release/clipsieve-gui.exe"
test -f "$EXE" || { echo "missing $EXE"; exit 1; }

echo "== staging $STAGE =="
rm -rf "$STAGE"
mkdir -p "$STAGE"
cp "$EXE" "$STAGE/ClipSieve.exe"
cp "$ROOT/docs/ClipSieve-使用说明.txt" "$STAGE/使用说明.txt" 2>/dev/null || true

echo "== zipping =="
ARCHIVE="$OUT/ClipSieve-$VERSION.zip"
rm -f "$ARCHIVE"
( cd "$OUT" && 7z a -tzip -mx=9 -mcu=on "$ARCHIVE" "ClipSieve-$VERSION" >/dev/null )

echo
echo "package folder : $STAGE"
echo "release archive: $ARCHIVE  ($(du -h "$ARCHIVE" | cut -f1))"
echo "exe            : $STAGE/ClipSieve.exe  ($(du -h "$STAGE/ClipSieve.exe" | cut -f1))"
