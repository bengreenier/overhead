#!/usr/bin/env bash
# Fetch the prebuilt, standalone Claude ACP adapter into
# target/agents/claude-agent-acp/ for CI and local test runs (overhead
# doesn't ship it: users bring any ACP agent). Prints the binary's path.
# Version and checksums are pinned; bump all of them together. See NOTES.md ("Claude ACP adapter") for why this exists and
# the plan to replace it with our own Rust adapter.
set -euo pipefail

VERSION="v0.115.0"
REPO="agentclientprotocol/claude-agent-acp"

case "$(uname -s)-$(uname -m)" in
  Darwin-arm64)  ASSET="claude-agent-acp-darwin-arm64.zip";  SHA="5aa6e9aa68b68a4e6a450442e886fb066fe5b50f4c964b5879a47027e1d407ce" ;;
  Darwin-x86_64) ASSET="claude-agent-acp-darwin-x64.zip";    SHA="600ba844bff70f9736c156fe1a4e7dccf144050d4e2d853a0f29e289dd0ee88a" ;;
  Linux-aarch64) ASSET="claude-agent-acp-linux-arm64.tar.gz"; SHA="551a8407b52ccc475aee66c3e6bda66fe386aa0f6f364781830d6d5203c33a9f" ;;
  Linux-x86_64)  ASSET="claude-agent-acp-linux-x64.tar.gz";   SHA="1548a88e466df76b3db429c3da0cb68fd39148ad55a5e8d857a20ab809076a81" ;;
  *) echo "unsupported platform: $(uname -s)-$(uname -m)" >&2; exit 1 ;;
esac

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DEST="$ROOT/target/agents/claude-agent-acp/$VERSION"
if [[ -x "$DEST/claude-agent-acp" ]]; then
  echo "$DEST/claude-agent-acp"
  exit 0
fi

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
curl -fsSL "https://github.com/$REPO/releases/download/$VERSION/$ASSET" -o "$TMP/$ASSET"
echo "$SHA  $TMP/$ASSET" | shasum -a 256 -c - >&2

mkdir -p "$DEST"
case "$ASSET" in
  *.zip)    unzip -q "$TMP/$ASSET" -d "$DEST" ;;
  *.tar.gz) tar xzf "$TMP/$ASSET" -C "$DEST" ;;
esac

BIN="$(find "$DEST" -type f -name claude-agent-acp | head -1)"
if [[ -z "$BIN" ]]; then
  echo "claude-agent-acp not found in $ASSET" >&2
  exit 1
fi
if [[ "$BIN" != "$DEST/claude-agent-acp" ]]; then
  mv "$(dirname "$BIN")"/* "$DEST"/
fi
chmod +x "$DEST/claude-agent-acp"
echo "$DEST/claude-agent-acp"
