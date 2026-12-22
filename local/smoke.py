#!/usr/bin/env python3
"""Loads the model once and answers three kinds of question, timing each.

  text     a short prompt, 48 new tokens: raw decoding speed
  review   one of wingsuit's reviewer prompts, as the session would send it
  image    a screenshot with a question: what a local look costs

Usage: smoke.py --model DIR [--lora DIR] [--image PNG] [--json out.json]
"""
import argparse
import json
import statistics
import sys
import time

import torch
from transformers import AutoModelForMultimodalLM, AutoProcessor


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--model", required=True)
    ap.add_argument("--lora")
    ap.add_argument("--image", default=None)
    ap.add_argument("--json")
    a = ap.parse_args()
    from PIL import Image

    started = time.time()
    model = AutoModelForMultimodalLM.from_pretrained(a.model, dtype=torch.bfloat16, device_map="cuda", trust_remote_code=True).eval()
    if a.lora:
        from peft import PeftModel
        model = PeftModel.from_pretrained(model, a.lora).eval()
    processor = AutoProcessor.from_pretrained(a.model, trust_remote_code=True)
    load_seconds = time.time() - started
    print(f"loaded in {load_seconds:.1f} s; {torch.cuda.memory_allocated() / 1e9:.2f} GB allocated; gpu free {torch.cuda.mem_get_info()[0] / 1e9:.2f} GB", flush=True)

    @torch.inference_mode()
    def ask(messages, max_new_tokens):
        inputs = processor.apply_chat_template(messages, add_generation_prompt=True, tokenize=True, return_dict=True, return_tensors="pt").to(model.device)
        prompt_tokens = int(inputs["input_ids"].shape[1])
        started = time.time()
        out = model.generate(**inputs, max_new_tokens=max_new_tokens, do_sample=False, generation_mode="text")
        elapsed = time.time() - started
        new_tokens = int(out.sequences.shape[1]) - prompt_tokens
        text = processor.decode(out.sequences[0, prompt_tokens:], skip_special_tokens=True).strip()
        return text, prompt_tokens, new_tokens, elapsed

    report = {"model": a.model, "lora": a.lora, "load_seconds": round(load_seconds, 1), "gpu": torch.cuda.get_device_name(0)}
    ask([{"role": "user", "content": "Say hello."}], 8)  # warm-up
    text, p, n, s = ask([{"role": "user", "content": "List five things to check before sending an email."}], 48)
    report["text"] = {"prompt_tokens": p, "new_tokens": n, "seconds": round(s, 2), "tokens_per_second": round(n / s, 1)}
    print(f"text: {p} in, {n} out in {s:.2f} s = {n / s:.1f} tok/s", flush=True)

    rows = [json.loads(line) for line in open(__import__("os").path.join(__import__("os").path.dirname(__file__), "data", "eval.jsonl"))]
    review = next(r for r in rows if r["skill"] == "review")["messages"][:-1]
    route = next(r for r in rows if r["skill"] == "route")["messages"][:-1]
    times = []
    for _ in range(3):
        text, p, n, s = ask(review, 160)
        times.append(s)
    report["review"] = {"prompt_tokens": p, "new_tokens": n, "seconds_median": round(statistics.median(times), 2), "answer": text[:200]}
    print(f"review: {p} in, {n} out, median {statistics.median(times):.2f} s\n  {text[:160]!r}", flush=True)
    text, p, n, s = ask(route, 64)
    report["route"] = {"prompt_tokens": p, "new_tokens": n, "seconds": round(s, 2), "answer": text[:120]}
    print(f"route: {p} in, {n} out in {s:.2f} s  {text!r}", flush=True)

    if a.image:
        image = Image.open(a.image).convert("RGB")
        times = []
        for _ in range(2):
            text, p, n, s = ask([{"role": "user", "content": [{"type": "image", "image": image}, {"type": "text", "text": "Where is the Send button in this screenshot? Answer with its centre as x,y in pixels."}]}], 48)
            times.append(s)
        report["image"] = {"size": image.size, "prompt_tokens": p, "new_tokens": n, "seconds_median": round(statistics.median(times), 2), "answer": text[:160]}
        print(f"image {image.size}: {p} in, {n} out, median {statistics.median(times):.2f} s\n  {text!r}", flush=True)
    report["peak_gpu_gb"] = round(torch.cuda.max_memory_allocated() / 1e9, 2)
    if a.json:
        json.dump(report, open(a.json, "w"), indent=1)
    print("ok", flush=True)


if __name__ == "__main__":
    main()