#!/usr/bin/env python3
"""wingsuit's local model, served with an OpenAI-compatible API.

Loads LFM3-Omni-2B (optionally with a LoRA adapter or a merged fine-tune) and
answers POST /v1/chat/completions on 127.0.0.1. Text in, text out, greedy
decoding unless the request asks for a temperature. Image parts are accepted
and passed to the model's vision encoder.

Usage: serve.py --model DIR [--lora DIR] [--port 8077]
"""
import argparse
import base64
import io
import json
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import torch

MODEL = None
PROCESSOR = None
NAME = "wingsuit-local"
LOCK = threading.Lock()


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, fmt, *args):
        pass

    def _send(self, code, body):
        data = json.dumps(body).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        if self.path.endswith("/health"):
            return self._send(200, {"ok": True, "model": NAME, "loaded": MODEL is not None})
        if self.path.endswith("/models"):
            return self._send(200, {"object": "list", "data": [{"id": NAME, "object": "model", "owned_by": "local"}]})
        self._send(404, {"error": {"message": "not found"}})

    def do_POST(self):
        global MODEL, PROCESSOR
        if not self.path.endswith("/chat/completions"):
            return self._send(404, {"error": {"message": "not found"}})
        length = int(self.headers.get("Content-Length") or 0)
        try:
            request = json.loads(self.rfile.read(length) or b"{}")
            conversation = []
            for message in request.get("messages", []):
                role = message.get("role", "user")
                content = message.get("content", "")
                if isinstance(content, list):
                    parts = []
                    for part in content:
                        kind = part.get("type")
                        if kind == "text":
                            parts.append({"type": "text", "text": part.get("text", "")})
                        elif kind == "image_url":
                            parts.append({"type": "image", "image": decode_image(part["image_url"]["url"])})
                    content = parts if len(parts) != 1 or parts[0]["type"] != "text" else parts[0]["text"]
                conversation.append({"role": role, "content": content})
            temperature = float(request.get("temperature") or 0.0)
            max_tokens = int(request.get("max_tokens") or 256)
            with LOCK:
                inputs = PROCESSOR.apply_chat_template(conversation, add_generation_prompt=True, tokenize=True, return_dict=True, return_tensors="pt").to(MODEL.device)
                prompt_tokens = int(inputs["input_ids"].shape[1])
                started = time.time()
                with torch.inference_mode():
                    out = MODEL.generate(**inputs, max_new_tokens=max_tokens, do_sample=temperature > 0, temperature=max(temperature, 1e-5), top_p=1.0 if temperature <= 0 else None, generation_mode="text")
                answer = PROCESSOR.decode(out.sequences[0, prompt_tokens:], skip_special_tokens=True).strip()
                completion_tokens = int(out.sequences.shape[1]) - prompt_tokens
                elapsed = time.time() - started
            print(f"{prompt_tokens:5d} in {completion_tokens:4d} out {elapsed:5.2f} s  {answer[:70]!r}", file=sys.stderr, flush=True)
            self._send(200, {
                "id": "chatcmpl-local", "object": "chat.completion", "created": int(time.time()), "model": NAME,
                "choices": [{"index": 0, "message": {"role": "assistant", "content": answer}, "finish_reason": "stop"}],
                "usage": {"prompt_tokens": prompt_tokens, "completion_tokens": completion_tokens, "total_tokens": prompt_tokens + completion_tokens},
            })
        except Exception as error:  # noqa: BLE001
            print("request failed:", repr(error), file=sys.stderr, flush=True)
            self._send(500, {"error": {"message": str(error)[:300]}})


def decode_image(url):
    from PIL import Image
    if url.startswith("data:"):
        _, _, payload = url.partition(",")
        image = Image.open(io.BytesIO(base64.b64decode(payload)))
    else:
        import urllib.request
        image = Image.open(io.BytesIO(urllib.request.urlopen(url, timeout=10).read()))
    return image.convert("RGB")


def main():
    global MODEL, PROCESSOR, NAME
    ap = argparse.ArgumentParser()
    ap.add_argument("--model", required=True)
    ap.add_argument("--lora")
    ap.add_argument("--port", type=int, default=8077)
    ap.add_argument("--name", default="wingsuit-local")
    a = ap.parse_args()
    from transformers import AutoModelForMultimodalLM, AutoProcessor

    NAME = a.name
    started = time.time()
    MODEL = AutoModelForMultimodalLM.from_pretrained(a.model, dtype=torch.bfloat16, device_map="cuda", trust_remote_code=True).eval()
    if a.lora:
        from peft import PeftModel
        MODEL = PeftModel.from_pretrained(MODEL, a.lora).eval()
    PROCESSOR = AutoProcessor.from_pretrained(a.model, trust_remote_code=True)
    print(f"loaded {a.model} in {time.time() - started:.1f} s, {torch.cuda.memory_allocated() / 1e9:.2f} GB on {torch.cuda.get_device_name(0)}", file=sys.stderr, flush=True)
    server = ThreadingHTTPServer(("127.0.0.1", a.port), Handler)
    print(f"listening on http://127.0.0.1:{a.port}/v1", file=sys.stderr, flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()