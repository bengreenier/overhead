#!/bin/bash
# Run a command with Claude Code (and so overhead's agents) pointed at a local
# Ollama model instead of Anthropic's API: free, offline test runs.
#
#   scripts/with-ollama.sh ./target/debug/overhead_app /tmp/scratch-repo
#   scripts/with-ollama.sh claude -p "hello"
#
# Env:
#   OVERHEAD_OLLAMA_MODEL    base model; needs tool support. Default on Apple
#                            silicon: gemma4:e4b-mxfp8 (8-bit, Ollama's MLX
#                            engine: 6-19 s a tool turn on Apple silicon vs ~20 s
#                            for GGUF); everywhere else gemma4:latest (GGUF,
#                            llama.cpp), as MLX builds only run on arm64 macOS
#   OVERHEAD_OLLAMA_CONTEXT  context window in tokens (default 65536; Claude
#                            Code's prompt and tools need well over 32k)
#   OLLAMA_HOST              server (default http://localhost:11434)
#
# Uses Ollama's Anthropic-compatible API (Ollama >= 0.14). Every model alias
# Claude Code resolves (sonnet, opus, haiku, the background model) maps to the
# local model, because overhead asks for models by alias.
set -euo pipefail
# Ollama picks the engine from the weight format: safetensors tags (-mlx,
# -mxfp8, -nvfp4) run on MLX, GGUF tags on llama.cpp; `ollama ps` shows which
# in its RUNNER column. Not the 4-bit gemma4:e4b-mlx: it skipped Claude Code's
# tool call in 6 of 9 runs, where mxfp8 and the GGUF build made it every time.
if [[ $(uname -s) == Darwin && $(uname -m) == arm64 ]]; then
  DEFAULT_MODEL=gemma4:e4b-mxfp8
else
  DEFAULT_MODEL=gemma4:latest
fi
MODEL=${OVERHEAD_OLLAMA_MODEL:-$DEFAULT_MODEL}
CTX=${OVERHEAD_OLLAMA_CONTEXT:-65536}
HOST=${OLLAMA_HOST:-http://localhost:11434}
[[ $HOST == http* ]] || HOST="http://$HOST"

if ! command -v ollama >/dev/null; then
  echo "with-ollama: ollama isn't installed (brew install ollama)" >&2; exit 1
fi
if ! curl -sf -m 3 "$HOST/api/version" >/dev/null; then
  echo "with-ollama: no Ollama server at $HOST (start the Ollama app or run: ollama serve)" >&2; exit 1
fi
if ! ollama show "$MODEL" >/dev/null 2>&1; then
  echo "with-ollama: pulling $MODEL…" >&2
  ollama pull "$MODEL" >&2
fi
# Captured first: with pipefail, `grep -q` exiting early would make the
# pipe fail even on a match.
CAPS=$(ollama show "$MODEL" 2>/dev/null || true)
if ! grep -qE '^[[:space:]]+tools[[:space:]]*$' <<<"$CAPS"; then
  echo "with-ollama: $MODEL doesn't support tools; agents need them" >&2; exit 1
fi

# A local variant with the context window set (no server restart needed).
LOCAL="overhead-test-$(echo "$MODEL" | tr ':/' '--')-${CTX}"
if ! ollama show "$LOCAL" >/dev/null 2>&1; then
  MODELFILE=$(mktemp -t overhead-modelfile)
  printf 'FROM %s\nPARAMETER num_ctx %s\n' "$MODEL" "$CTX" > "$MODELFILE"
  ollama create "$LOCAL" -f "$MODELFILE" >&2
  rm -f "$MODELFILE"
fi

export ANTHROPIC_BASE_URL="$HOST"
export ANTHROPIC_AUTH_TOKEN=ollama
export ANTHROPIC_API_KEY=""
export ANTHROPIC_MODEL="$LOCAL"
export ANTHROPIC_DEFAULT_OPUS_MODEL="$LOCAL"
export ANTHROPIC_DEFAULT_SONNET_MODEL="$LOCAL"
export ANTHROPIC_DEFAULT_HAIKU_MODEL="$LOCAL"
export ANTHROPIC_SMALL_FAST_MODEL="$LOCAL"
export CLAUDE_CODE_SUBAGENT_MODEL="$LOCAL"
# No telemetry/update calls to Anthropic from a test run.
export CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1
# overhead ships no agent: unless one is chosen, test runs use the pinned,
# checksummed Claude adapter (fetched once into target/).
if [[ -z ${OVERHEAD_AGENT:-} ]] && ! command -v claude-agent-acp >/dev/null; then
  OVERHEAD_AGENT=$("$(dirname "$0")/fetch-claude-acp.sh")
  export OVERHEAD_AGENT
fi
echo "with-ollama: $LOCAL at $HOST" >&2
exec "$@"
