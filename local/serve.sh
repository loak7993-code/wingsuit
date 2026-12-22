#!/bin/bash
# wingsuit's local model: LFM3-Omni-2B on 127.0.0.1:8077 with an OpenAI-style API.
# Prefers llama.cpp (fast, about 3 GB of video memory); falls back to the
# Python server while llama.cpp is not built. Logs to logs/server.log.
set -eu
here="$(cd "$(dirname "$0")" && pwd)"
mkdir -p "$here/logs"
port="${WINGSUIT_LOCAL_PORT:-8077}"
if [ -x "$here/llama.cpp/build/bin/llama-server" ]; then
  exec "$here/llama.cpp/build/bin/llama-server" \
    --model "$here/models/gguf/LFM3-Omni-2B-Q8_0.gguf" \
    --mmproj "$here/models/gguf/mmproj-LFM3-Omni-2B-Q8_0.gguf" \
    --alias wingsuit-local \
    --host 127.0.0.1 --port "$port" \
    --ctx-size 8192 --parallel 2 \
    --reasoning off --temp 0 \
    --no-webui >> "$here/logs/server.log" 2>&1
fi
exec "$here/.venv/bin/python" "$here/serve.py" --model "$here/models/LFM3-Omni-2B" --port "$port" >> "$here/logs/server.log" 2>&1