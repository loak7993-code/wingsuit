#!/usr/bin/env python3
"""Ask a grounding model where an element is, on a screenshot, and score the answer.

    python3 ground_test.py --api http://127.0.0.1:8078/v1 --image frame.png [--repeat 3]

The model is asked with the prompt GUI-Owl was trained with (see train.py). Its
answer is a left_click tool call in 0-1000 relative to the screenshot.
"""
import argparse
import base64
import json
import re
import sys
import time
import urllib.request

TOOL_SYSTEM = """
You are a helpful assistant. The user will give you an instruction, and you MUST left click on the corresponding UI element via tool call. If you are not sure about where to click, guess a most likely one.

# Tools

You may call one or more functions to assist with the user query.

You are provided with function signatures within <tools></tools> XML tags:
<tools>
{"type": "function", "function": {"name": "computer_use", "description": "Use a mouse to interact with a computer.\n* The screen's resolution is 1000x1000.\n* Make sure to click any buttons, links, icons, etc with the cursor tip in the center of the element. \n* You can only use the left_click action to interact with the computer.", "parameters": {"properties": {"action": {"description": "The action to perform. The available actions are:\n* `left_click`: Click the left mouse button with coordinate (x, y).", "enum": ["left_click"], "type": "string"}, "coordinate": {"description": "(x, y): The x (pixels from the left edge) and y (pixels from the top edge) coordinates to move the mouse to. Required only for `action=left_click`.", "type": "array"}, "required": ["action"], "type": "object"}}}
</tools>

For each function call, return a json object with function name and arguments within <tool_call></tool_call> XML tags:
<tool_call>
{"name": <function-name>, "arguments": <args-json-object>}
</tool_call>
""".strip()

COORD_RE = re.compile(r"\[\s*(\d{1,4})\s*,\s*(\d{1,4})\s*\]")


def parse_point(text):
    found = COORD_RE.findall(text)
    if not found:
        return None
    x, y = (int(v) for v in found[-1])
    return (x, y) if 0 <= x <= 1000 and 0 <= y <= 1000 else None


def png_size(path):
    head = open(path, "rb").read(24)
    assert head[:8] == b"\x89PNG\r\n\x1a\n", "not a PNG"
    return int.from_bytes(head[16:20], "big"), int.from_bytes(head[20:24], "big")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--api", default="http://127.0.0.1:8078/v1")
    ap.add_argument("--image", required=True)
    ap.add_argument("--repeat", type=int, default=1)
    ap.add_argument("--set", default="demo", help="demo: the fake mail app's known boxes; or a JSON list of [name, x, y, w, h]")
    a = ap.parse_args()
    w, h = png_size(a.image)
    # Boxes of the fake mail app in crates/wingsuit/src/demo.rs (Rect::new(x, y, w, h)), with phrasings.
    demo = [
        ("Send", "the Send button", 800, 630, 180, 44),
        ("Send", "Send", 800, 630, 180, 44),
        ("Send", "click the button that sends the email", 800, 630, 180, 44),
        ("Cancel", "the Cancel button", 680, 630, 100, 44),
        ("Cancel", "Cancel", 680, 630, 100, 44),
        ("To", "the To field", 280, 180, 720, 44),
        ("To", "where the recipient's address goes", 280, 180, 720, 44),
        ("Body", "the message body", 280, 260, 720, 250),
        ("Body", "the area where the message text is typed", 280, 260, 720, 250),
    ]
    cases = demo if a.set == "demo" else [(n, n, *b) for n, *b in json.load(open(a.set))]
    image = base64.b64encode(open(a.image, "rb").read()).decode()
    url = a.api.rstrip("/") + "/chat/completions"
    n = hit = failed = 0
    times = []
    print(f"image {a.image} {w}x{h}; api {url}")
    for name, instruction, x, y, bw, bh in cases:
        for _ in range(a.repeat):
            body = json.dumps({
                "messages": [
                    {"role": "system", "content": TOOL_SYSTEM},
                    {"role": "user", "content": [
                        {"type": "image_url", "image_url": {"url": "data:image/png;base64," + image}},
                        {"type": "text", "text": instruction},
                    ]},
                ],
                "max_tokens": 48, "temperature": 0,
            }).encode()
            req = urllib.request.Request(url, data=body, headers={"Content-Type": "application/json"})
            t0 = time.time()
            try:
                with urllib.request.urlopen(req, timeout=300) as r:
                    reply = json.loads(r.read())
                text = reply["choices"][0]["message"]["content"].strip()
                usage = reply.get("usage", {})
            except Exception as e:
                failed += 1
                print(f"  {name:7s} {instruction!r}: REQUEST FAILED {e!r}")
                continue
            dt = time.time() - t0
            times.append(dt)
            rel = parse_point(text)
            n += 1
            if rel is None:
                failed += 1
                ok = False
                px = py = None
            else:
                px, py = round(rel[0] / 1000 * w), round(rel[1] / 1000 * h)
                ok = x <= px <= x + bw and y <= py <= y + bh
                hit += ok
            print(f"  {name:7s} {instruction!r}: {'HIT ' if ok else 'MISS'} at ({px}, {py}) box ({x}, {y}, {bw}, {bh})  {dt:.2f}s  "
                  f"{usage.get('prompt_tokens', '?')} in / {usage.get('completion_tokens', '?')} out  {text[:70]!r}")
    if times:
        times.sort()
        print(f"RESULT in-box {hit}/{n} ({hit / max(n, 1):.0%}), unparsed or failed {failed}, "
              f"latency median {times[len(times) // 2]:.2f}s min {times[0]:.2f}s max {times[-1]:.2f}s")


if __name__ == "__main__":
    sys.exit(main())