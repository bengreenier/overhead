#!/usr/bin/env bash
# Fetch the prebuilt, standalone Claude ACP adapter (no Node required) into
# target/agents/claude-agent-acp/. Version and checksums are pinned; bump all
# of them together. See NOTES.md ("Claude ACP adapter") for why this exists and
# the plan to replace it with our own Rust adapter.
set -euo pipefail

VERSION="v0.110.0"
REPO="agentclientprotocol/claude-agent-acp"

case "$(uname -s)-$(uname -m)" in
  Darwin-arm64)  ASSET="claude-agent-acp-darwin-arm64.zip";  SHA="9b6e176ea52947442b0f995c7cd8a1718fd806fc8563bf92d81fb9dfd7010877" ;;
  Darwin-x86_64) ASSET="claude-agent-acp-darwin-x64.zip";    SHA="bde50c8616718a0a2657486fc2c635e21d58744a6bfbb847ff374145f4649c67" ;;
  Linux-aarch64) ASSET="claude-agent-acp-linux-arm64.tar.gz"; SHA="835aa9118559aa41ef689e0be0616f6b73df64ca09f4d61336353d7dcc343917" ;;
  Linux-x86_64)  ASSET="claude-agent-acp-linux-x64.tar.gz";   SHA="f1e507f7bae512d3d7162e65f3c3e7a4a90b88fca17a81007ecac92d2028b9c7" ;;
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
