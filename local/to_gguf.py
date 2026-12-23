#!/usr/bin/env python3
"""Merge a LoRA adapter into LFM3-Omni-2B and write a GGUF for llama.cpp.

Only the language model is written (the text half of the omni model), which is
all the reviewer and the front desk need. The merged Hugging Face copy lives in
a temporary directory and is deleted afterwards.

Usage: to_gguf.py --model DIR --lora DIR --out model.gguf [--outtype q8_0]
"""
import argparse
import os
import shutil
import subprocess
import sys

import torch


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--model", required=True)
    ap.add_argument("--lora", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--outtype", default="q8_0")
    a = ap.parse_args()
    from peft import PeftModel
    from transformers import AutoModelForMultimodalLM, AutoProcessor

    print("loading on the CPU to merge", flush=True)
    model = AutoModelForMultimodalLM.from_pretrained(a.model, dtype=torch.bfloat16, device_map="cpu", trust_remote_code=True)
    model = PeftModel.from_pretrained(model, a.lora)
    model = model.merge_and_unload()
    tmp = a.out + ".hf"
    shutil.rmtree(tmp, ignore_errors=True)
    processor = AutoProcessor.from_pretrained(a.model, trust_remote_code=True)
    model.save_pretrained(tmp)
    processor.save_pretrained(tmp)
    # The converter reads the model's own code and template files too.
    for name in os.listdir(a.model):
        src = os.path.join(a.model, name)
        if os.path.isfile(src) and (name.endswith((".py", ".jinja", ".json")) or name in ("LICENSE", "README.md")):
            shutil.copy2(src, os.path.join(tmp, name))
    del model
    here = os.path.dirname(os.path.abspath(__file__))
    convert = os.path.join(here, "llama.cpp", "conversion", "..", "convert_hf_to_gguf.py")
    print("converting", flush=True)
    result = subprocess.run([sys.executable, os.path.abspath(convert), tmp, "--outfile", a.out, "--outtype", a.outtype])
    shutil.rmtree(tmp, ignore_errors=True)
    if result.returncode != 0:
        raise SystemExit(f"conversion failed with exit {result.returncode}")
    print("wrote", a.out, f"{os.path.getsize(a.out) / 1e9:.2f} GB", flush=True)


if __name__ == "__main__":
    main()