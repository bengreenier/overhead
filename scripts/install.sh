#!/usr/bin/env bash
# Install overhead as an app you work in, kept apart from the dev builds you
# work on: a release build in its own bundle (process name "Overhead", not
# "overhead_app"), plus an `overhead` command that opens a repo in it. No
# agent is bundled: bring any ACP agent (claude-agent-acp on your PATH, a
# choice in Settings → Agents, or $OVERHEAD_AGENT). Dev builds (`cargo run`,
# target/debug/overhead_app) use a separate data dir, so the two never share
# boards or settings.
#
#   scripts/install.sh            # ~/Applications/Overhead.app + ~/.local/bin/overhead
#   APP_DIR=/Applications BIN_DIR=/usr/local/bin scripts/install.sh
#   SIGN_IDENTITY="Apple Development: …" scripts/install.sh
#
# macOS only lets a bundle use UNUserNotificationCenter (notifications you
# can click to land on a branch) when it's signed with a real identity; an
# ad-hoc signature gets "Notifications are not allowed for this
# application" and overhead falls back to plain osascript notifications.
# The first "Apple Development" (else "Developer ID Application") identity
# in your keychain is used if there is one; a free Apple ID added in Xcode →
# Settings → Accounts → Manage Certificates gives you one.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
APP_DIR="${APP_DIR:-$HOME/Applications}"
BIN_DIR="${BIN_DIR:-$HOME/.local/bin}"

cd "$ROOT"
cargo build --release -p overhead_app
APP_VERSION="$(cargo metadata --no-deps --format-version 1 \
  | sed -n 's/.*"name":"overhead_app","version":"\([^"]*\)".*/\1/p')"

case "$(uname -s)" in
Darwin)
  APP="$APP_DIR/Overhead.app"
  STAGE="$(mktemp -d)/Overhead.app"
  mkdir -p "$STAGE/Contents/MacOS" "$STAGE/Contents/Resources"
  cp "$ROOT/target/release/overhead_app" "$STAGE/Contents/MacOS/Overhead"
  cp "$ROOT/assets/brand/Overhead.icns" "$STAGE/Contents/Resources/Overhead.icns"
  cat > "$STAGE/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Overhead</string>
  <key>CFBundleDisplayName</key><string>Overhead</string>
  <key>CFBundleIdentifier</key><string>dev.overhead.app</string>
  <key>CFBundleExecutable</key><string>Overhead</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleIconFile</key><string>Overhead</string>
  <key>CFBundleShortVersionString</key><string>${APP_VERSION:-0.0.0}</string>
  <key>CFBundleVersion</key><string>${APP_VERSION:-0.0.0}</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
  # A real identity if there is one (notifications need it), else ad-hoc so
  # macOS still runs a locally built bundle.
  IDENTITY="${SIGN_IDENTITY:-}"
  if [ -z "$IDENTITY" ]; then
    IDENTITY="$(security find-identity -p codesigning -v 2>/dev/null \
      | grep -E '"(Apple Development|Developer ID Application):' \
      | head -1 | sed -E 's/.*"(.*)"/\1/' || true)"
  fi
  if [ -n "$IDENTITY" ]; then
    echo "Signing with: $IDENTITY"
    codesign --force --deep --sign "$IDENTITY" "$STAGE" >/dev/null
  else
    echo "No signing identity found: ad-hoc signature (notifications fall back to osascript)."
    codesign --force --deep --sign - "$STAGE" >/dev/null
  fi
  mkdir -p "$APP_DIR"
  rm -rf "$APP"
  mv "$STAGE" "$APP"
  EXE="$APP/Contents/MacOS/Overhead"
  ;;
Linux)
  SHARE="${XDG_DATA_HOME:-$HOME/.local/share}/overhead/install"
  rm -rf "$SHARE"
  mkdir -p "$SHARE/bin"
  cp "$ROOT/target/release/overhead_app" "$SHARE/bin/Overhead"
  EXE="$SHARE/bin/Overhead"
  ;;
*)
  echo "unsupported platform: $(uname -s)" >&2
  exit 1
  ;;
esac

mkdir -p "$BIN_DIR"
cat > "$BIN_DIR/overhead" <<SHIM
#!/usr/bin/env bash
# Open a repo (default: the current directory) in the installed overhead;
# `overhead mcp` relays an outside agent's MCP to it.
exec "$EXE" "\$@"
SHIM
chmod +x "$BIN_DIR/overhead"

echo "Installed $EXE"
echo "Run: overhead [repo-dir]   (make sure $BIN_DIR is on your PATH)"
if [ -z "${OVERHEAD_AGENT:-}" ] && ! command -v claude-agent-acp >/dev/null; then
  echo "Agent: overhead runs any ACP agent and ships none. For Claude, install claude-agent-acp"
  echo "  (https://github.com/agentclientprotocol/claude-agent-acp/releases) on your PATH,"
  echo "  or choose an agent in Settings → Agents."
fi
echo "Outside agents: turn on Settings → Board tools → \"Let outside agents use the board\", then: claude mcp add overhead -- overhead mcp"
