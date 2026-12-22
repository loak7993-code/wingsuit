#!/bin/bash
# wingsuit's local model: LFM3-Omni-2B on 127.0.0.1:8077 with an OpenAI-style API.
# Needs llama.cpp, built from source (see README). About 1.5 GB of video memory
# when idle. Text only: screenshots stay with the cloud provider. Logs to logs/server.log.
set -eu
here="$(cd "$(dirname "$0")" && pwd)"
mkdir -p "$here/logs"
port="${WINGSUIT_LOCAL_PORT:-8077}"
if [ -x "$here/llama.cpp/build/bin/llama-server" ]; then
  exec "$here/llama.cpp/build/bin/llama-server" \
    --model "$here/models/gguf/LFM3-Omni-2B-Q8_0.gguf" \
    --alias wingsuit-local \
    --host 127.0.0.1 --port "$port" \
    --ctx-size 8192 --parallel 2 \
    --reasoning off --temp 0 \
    --no-webui >> "$here/logs/server.log" 2>&1
fi
echo "llama.cpp is not built: $here/llama.cpp/build/bin/llama-server" >&2
exit 1