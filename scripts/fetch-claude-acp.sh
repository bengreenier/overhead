#!/usr/bin/env bash
# Fetch the prebuilt, standalone Claude ACP adapter into
# target/agents/claude-agent-acp/ for CI and local test runs (overhead
# doesn't ship it: users bring any ACP agent). Prints the binary's path.
# Version and checksums are pinned; bump all of them together. See NOTES.md ("Claude ACP adapter") for why this exists and
# the plan to replace it with our own Rust adapter.
set -euo pipefail

VERSION="v0.113.0"
REPO="agentclientprotocol/claude-agent-acp"

case "$(uname -s)-$(uname -m)" in
  Darwin-arm64)  ASSET="claude-agent-acp-darwin-arm64.zip";  SHA="68064a101b35cb4b671861270909435c083fdcd35701043394d6e376b192b482" ;;
  Darwin-x86_64) ASSET="claude-agent-acp-darwin-x64.zip";    SHA="3ecfe12daa3171bc9a2dbdb07b616ac053e360aa548f69c61f051b8450d9078b" ;;
  Linux-aarch64) ASSET="claude-agent-acp-linux-arm64.tar.gz"; SHA="b695145e2ef07bb8ff9ce8aa9277e5538ff834a6c625fc4b5710116ded228abf" ;;
  Linux-x86_64)  ASSET="claude-agent-acp-linux-x64.tar.gz";   SHA="493595c4caef6dfb5d20f187ae96f887188262a281b0db95bb794d1977ddaf02" ;;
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
