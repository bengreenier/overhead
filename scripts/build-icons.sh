#!/usr/bin/env bash
# Rebuilds the raster icons from the SVGs in assets/brand (macOS only: it
# rasterizes with AppKit and packs the .icns with iconutil). Run it after
# changing overhead-icon.svg or site/static/favicon.svg; the outputs are
# checked in so builds never need a rasterizer.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
swiftc -O "$ROOT/scripts/rasterize-svg.swift" -o "$TMP/rasterize"
mkdir "$TMP/Overhead.iconset"
for s in 16 32 128 256 512; do
  "$TMP/rasterize" "$ROOT/assets/brand/overhead-icon.svg" "$TMP/Overhead.iconset/icon_${s}x${s}.png" "$s"
  "$TMP/rasterize" "$ROOT/assets/brand/overhead-icon.svg" "$TMP/Overhead.iconset/icon_${s}x${s}@2x.png" "$((s * 2))"
done
iconutil -c icns "$TMP/Overhead.iconset" -o "$ROOT/assets/brand/Overhead.icns"
"$TMP/rasterize" "$ROOT/site/static/favicon.svg" "$ROOT/site/static/apple-touch-icon.png" 180
echo "Wrote assets/brand/Overhead.icns and site/static/apple-touch-icon.png"
