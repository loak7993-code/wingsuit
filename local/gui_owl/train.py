#!/usr/bin/env python3
"""Fine-tune GUI-Owl-1.5-4B-Instruct to point at desktop UI elements, then export a GGUF.

Runs on one rented GPU (H100, 4090, anything with 24 GB). Public data only:
ShowUI-desktop for training, ScreenSpot-v2 and a held-out slice for scoring.
Every stage is written to report.json as it finishes, so a crash late in the run
still leaves a complete record of what came before.

    python train.py --out /workspace/wingsuit-gui-owl-4b --dtype bf16
"""
import argparse
import json
import math
import os
import random
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path

T0 = time.time()
REPORT = {"stages": {}}
OUT = None

# The grounding prompt GUI-Owl was trained with (the one KV-Ground and
# ScreenSpot-Pro-GUI-Grounding use for Qwen3-VL): a system message with the
# tool, the bare instruction as the user text, a left_click tool call in 0-1000.
# Training, scoring and wingsuit itself all use exactly this.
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


def log(*a):
    print(f"[{time.time() - T0:7.0f}s]", *a, flush=True)


def stage(name, **kw):
    REPORT["stages"][name] = {**kw, "at_s": round(time.time() - T0)}
    if OUT:
        (Path(OUT) / "report.json").write_text(json.dumps(REPORT, indent=2, default=str))
    log(name, json.dumps(kw, default=str)[:900])


def sh(cmd, check=True):
    r = subprocess.run(cmd, shell=True, capture_output=True, text=True)
    if check and r.returncode != 0:
        raise RuntimeError(f"{cmd} exited {r.returncode}: {(r.stdout + r.stderr)[-800:]}")
    return r.stdout.strip()


def format_answer(x, y):
    return '<tool_call>\n{"name": "computer_use", "arguments": {"action": "left_click", "coordinate": [%d, %d]}}\n</tool_call>' % (x, y)


def parse_point(text):
    """The last [x, y] in the text, in 0-1000, or None. The prompt has no such pair."""
    found = COORD_RE.findall(text)
    if not found:
        return None
    x, y = (int(v) for v in found[-1])
    return (x, y) if 0 <= x <= 1000 and 0 <= y <= 1000 else None


def to_relative(px, py, w, h):
    return round(px / w * 1000), round(py / h * 1000)


def in_box(rel, bbox, w, h):
    x, y = rel
    px, py = x / 1000 * w, y / 1000 * h
    x0, y0, x1, y1 = bbox[:4]
    return x0 <= px <= x1 and y0 <= py <= y1


def main():
    global OUT
    ap = argparse.ArgumentParser()
    ap.add_argument("--model", default="mPLUG/GUI-Owl-1.5-4B-Instruct")
    ap.add_argument("--out", default="/workspace/wingsuit-gui-owl-4b")
    ap.add_argument("--tmp", default="/workspace/tmp")
    ap.add_argument("--dtype", choices=["bf16", "fp16"], default="bf16")
    ap.add_argument("--max-pixels", type=int, default=1_003_520, help="about one megapixel: about a thousand image tokens")
    ap.add_argument("--lora-r", type=int, default=32)
    ap.add_argument("--lora-alpha", type=int, default=64)
    ap.add_argument("--lr", type=float, default=1e-4)
    ap.add_argument("--epochs", type=float, default=2)
    ap.add_argument("--batch", type=int, default=4)
    ap.add_argument("--accum", type=int, default=4)
    ap.add_argument("--train-hours", type=float, default=2.5, help="wall-clock cap so the export always happens")
    ap.add_argument("--holdout-screenshots", type=int, default=300)
    ap.add_argument("--eval-cap", type=int, default=800)
    ap.add_argument("--seed", type=int, default=0)
    a = ap.parse_args()
    CFG = vars(a)
    OUT = a.out
    REPORT["config"] = CFG
    Path(a.out).mkdir(parents=True, exist_ok=True)
    Path(a.tmp).mkdir(parents=True, exist_ok=True)
    stage("start", host=sh("hostname"), gpu=sh("nvidia-smi --query-gpu=name,memory.total --format=csv,noheader"))

    import torch
    import transformers
    import peft
    import torch.utils.data as tud
    from PIL import Image
    from datasets import load_dataset
    from transformers import AutoProcessor, Trainer, TrainerCallback, TrainingArguments
    from peft import LoraConfig, get_peft_model
    # Newer transformers renamed the model class; take whichever exists.
    AutoModel = getattr(transformers, "AutoModelForMultimodalLM", None) or getattr(transformers, "AutoModelForImageTextToText")
    dtype = torch.bfloat16 if a.dtype == "bf16" else torch.float16
    stage("versions", torch=torch.__version__, cuda=torch.version.cuda, transformers=transformers.__version__, peft=peft.__version__,
          model_class=AutoModel.__name__)
    assert torch.cuda.is_available(), "no GPU"

    def prep_image(img):
        """RGB, scaled down to at most max_pixels, so every screenshot costs about the same tokens."""
        img = img.convert("RGB")
        w, h = img.size
        scale = min(1.0, math.sqrt(a.max_pixels / (w * h)))
        if scale < 1.0:
            img = img.resize((max(32, int(w * scale)), max(32, int(h * scale))), Image.LANCZOS)
        return img

    # ---------------------------------------------------------------- data
    log("downloading ShowUI-desktop")
    showui = load_dataset("showlab/ShowUI-desktop", split="train")
    urls = sorted(set(showui["image_url"]))
    random.Random(a.seed).shuffle(urls)
    held_urls = set(urls[:a.holdout_screenshots])
    train_idx = [i for i, u in enumerate(showui["image_url"]) if u not in held_urls]
    held_idx = [i for i, u in enumerate(showui["image_url"]) if u in held_urls]
    random.Random(a.seed + 1).shuffle(train_idx)
    stage("data", train=len(train_idx), heldout=len(held_idx), columns=showui.column_names)

    def showui_row(i):
        r = showui[i]
        img = r["image"]
        w, h = img.size
        px, py = r["point"]
        return {"img": img, "instruction": r["instruction"], "bbox": [float(v) for v in r["bbox"]], "size": (w, h),
                "rel": to_relative(px, py, w, h), "platform": "desktop"}

    ss_rows = []
    try:
        ss = load_dataset("HongxinLi/ScreenSpot_v2", split="test")
        cols = ss.column_names
        img_col = next(c for c in ("image", "img", "screenshot") if c in cols)
        ins_col = next(c for c in ("instruction", "text", "description") if c in cols)
        for r in ss:
            img = r[img_col]
            w, h = img.size
            ss_rows.append({"img": img, "instruction": r[ins_col], "bbox": [float(v) for v in r["bbox"]], "size": (w, h),
                            "rel": None, "platform": str(r.get("platform", r.get("group", "")))})
        log("ScreenSpot-v2 rows", len(ss_rows), "columns", cols)
    except Exception as e:
        log("ScreenSpot-v2 unavailable, scoring on the held-out slice only:", repr(e)[:300])
    held_rows = sorted((showui_row(i) for i in held_idx), key=lambda c: c["instruction"])
    desks = [c for c in ss_rows if "desktop" in c["platform"].lower()]

    # ---------------------------------------------------------------- model
    log("loading", a.model)
    processor = AutoProcessor.from_pretrained(a.model)
    try:
        processor.image_processor.size = {"shortest_edge": 65536, "longest_edge": a.max_pixels}
    except Exception as e:
        log("could not set the image size on the processor; prep_image already caps every screenshot:", repr(e)[:200])
    model = AutoModel.from_pretrained(a.model, torch_dtype=dtype, attn_implementation="sdpa", device_map={"": 0})
    model.config.use_cache = False
    vision = None
    for path in ("visual", "vision_tower", "model.visual", "model.vision_tower"):
        obj = model
        for part in path.split("."):
            obj = getattr(obj, part, None)
            if obj is None:
                break
        if obj is not None:
            vision = obj
            log("vision tower at", path)
            break
    assert vision is not None, "no vision tower found on the model"
    for p in vision.parameters():
        p.requires_grad_(False)

    def prompt_text(instruction):
        messages = [{"role": "system", "content": TOOL_SYSTEM},
                    {"role": "user", "content": [{"type": "image"}, {"type": "text", "text": instruction}]}]
        return processor.apply_chat_template(messages, tokenize=False, add_generation_prompt=True)

    # ---------------------------------------------------------------- scoring
    @torch.no_grad()
    def evaluate(m, rows, name, cap=None):
        """In-box accuracy of left_click answers, one generate per batch of 8."""
        m.eval()
        m.config.use_cache = True
        rows = rows[:cap] if cap else rows
        n = hit = unparsed = 0
        t = time.time()
        for i in range(0, len(rows), 8):
            chunk = [rows[j] for j in range(i, min(i + 8, len(rows)))]
            enc = processor(text=[prompt_text(c["instruction"]) for c in chunk],
                            images=[prep_image(c["img"]) for c in chunk], return_tensors="pt", padding=True).to("cuda")
            out = m.generate(**enc, max_new_tokens=48, do_sample=False)
            for c, ids in zip(chunk, out):
                rel = parse_point(processor.tokenizer.decode(ids, skip_special_tokens=True))
                n += 1
                if rel is None:
                    unparsed += 1
                else:
                    hit += in_box(rel, c["bbox"], *c["size"])
            if n % 200 < 8:
                log(f"  {name}: {n}/{len(rows)}  in-box {hit / n:.3f}")
        acc = hit / max(n, 1)
        m.config.use_cache = False
        res = {"in_box": round(acc, 4), "n": n, "hit": hit, "unparsed": unparsed, "seconds": round(time.time() - t)}
        log(f"{name}: {res}")
        return res

    base_held = evaluate(model, held_rows, "base / held-out ShowUI-desktop")
    base_ss = evaluate(model, ss_rows, "base / ScreenSpot-v2", cap=a.eval_cap) if ss_rows else None
    base_desk = evaluate(model, desks[:400], "base / ScreenSpot-v2 desktop") if len(desks) >= 50 else None
    stage("base", heldout=base_held, screenspot=base_ss, screenspot_desktop=base_desk, n_desktop=len(desks))

    # ---------------------------------------------------------------- LoRA
    PROJS = {"q_proj", "k_proj", "v_proj", "o_proj", "gate_proj", "up_proj", "down_proj"}
    targets = [n for n, m in model.named_modules()
               if isinstance(m, torch.nn.Linear) and n.split(".")[-1] in PROJS and ".layers." in n and "visual" not in n and "vision" not in n]
    log("LoRA target modules:", len(targets), "e.g.", targets[:2])
    assert len(targets) >= 28, f"too few target modules ({len(targets)}): the module paths changed"
    model = get_peft_model(model, LoraConfig(r=a.lora_r, lora_alpha=a.lora_alpha, lora_dropout=0.05,
                                              target_modules=targets, task_type="CAUSAL_LM", bias="none"))
    model.print_trainable_parameters()
    model.gradient_checkpointing_enable()
    model.enable_input_require_grads()

    class Ground(tud.Dataset):
        def __init__(self, idx):
            self.idx = idx

        def __len__(self):
            return len(self.idx)

        def __getitem__(self, k):
            return showui_row(self.idx[k])

    def collate(chunk):
        prompts = [prompt_text(c["instruction"]) for c in chunk]
        imgs = [prep_image(c["img"]) for c in chunk]
        enc = processor(text=[p + format_answer(*c["rel"]) + "<|im_end|>\n" for p, c in zip(prompts, chunk)],
                        images=imgs, return_tensors="pt", padding=True)
        labels = enc["input_ids"].clone()
        labels[enc["attention_mask"] == 0] = -100
        # Learn from the answer only: mask the prompt of each row, wherever padding put it.
        for j in range(len(chunk)):
            plen = processor(text=[prompts[j]], images=[imgs[j]], return_tensors="pt")["input_ids"].shape[1]
            start = int(enc["attention_mask"][j].nonzero()[0])
            labels[j, :start + plen] = -100
        enc["labels"] = labels
        return enc

    train_t0 = time.time()

    class TimeCap(TrainerCallback):
        """Stops training at the wall-clock cap so merge and export always happen."""

        def on_step_end(self, args, state, control, **kw):
            if time.time() - train_t0 > a.train_hours * 3600:
                log("training time cap reached at step", state.global_step)
                control.should_training_stop = True

    steps_per_epoch = math.ceil(len(train_idx) / (a.batch * a.accum))
    args = TrainingArguments(
        output_dir=a.out + "/ckpt",
        per_device_train_batch_size=a.batch, gradient_accumulation_steps=a.accum,
        learning_rate=a.lr, lr_scheduler_type="cosine", warmup_ratio=0.03,
        num_train_epochs=a.epochs, max_grad_norm=1.0,
        logging_steps=20, save_strategy="no",
        bf16=(a.dtype == "bf16"), fp16=(a.dtype == "fp16"),
        report_to=[], dataloader_num_workers=6, remove_unused_columns=False, seed=a.seed,
    )
    trainer = Trainer(model=model, args=args, train_dataset=Ground(train_idx), data_collator=collate, callbacks=[TimeCap()])
    log("optimizer steps per epoch:", steps_per_epoch)
    trainer.train()
    losses = [h.get("loss") for h in trainer.state.log_history if "loss" in h]
    trainer.save_model(a.out + "/lora")
    processor.save_pretrained(a.out + "/lora")
    stage("train", seconds=round(time.time() - train_t0), global_step=trainer.state.global_step,
          first_loss=losses[0] if losses else None, last_loss=losses[-1] if losses else None)

    tuned_held = evaluate(model, held_rows, "tuned / held-out ShowUI-desktop")
    tuned_ss = evaluate(model, ss_rows, "tuned / ScreenSpot-v2", cap=a.eval_cap) if ss_rows else None
    tuned_desk = evaluate(model, desks[:400], "tuned / ScreenSpot-v2 desktop") if len(desks) >= 50 else None
    stage("tuned", heldout=tuned_held, screenspot=tuned_ss, screenspot_desktop=tuned_desk)

    # ---------------------------------------------------------------- export
    log("merging the LoRA into the base weights")
    merged = model.merge_and_unload()
    merged_dir = a.tmp + "/merged"
    merged.save_pretrained(merged_dir, safe_serialization=True)
    processor.save_pretrained(merged_dir)
    for name in ("preprocessor_config.json", "processor_config.json", "chat_template.json", "tokenizer_config.json"):
        src = Path(a.out, "lora", name)
        if src.exists() and not Path(merged_dir, name).exists():
            shutil.copy2(src, Path(merged_dir, name))
    del merged
    torch.cuda.empty_cache()
    stage("merged", dir=merged_dir)

    gguf_dir = Path(a.out) / "gguf"
    gguf_dir.mkdir(exist_ok=True)
    try:
        if not Path(a.tmp + "/llama.cpp/convert_hf_to_gguf.py").exists():
            sh(f"git clone --depth 1 -q https://github.com/ggml-org/llama.cpp {a.tmp}/llama.cpp")
        sh(f"{sys.executable} -m pip install -q -r {a.tmp}/llama.cpp/gguf-py/requirements.txt")
        convert = [sys.executable, f"{a.tmp}/llama.cpp/convert_hf_to_gguf.py", merged_dir]
        t = time.time()
        r1 = subprocess.run(convert + ["--outtype", "q8_0", "--outfile", str(gguf_dir / "wingsuit-gui-owl-4b-q8_0.gguf")], capture_output=True, text=True)
        log("text model conversion:", (r1.stdout + r1.stderr).strip().splitlines()[-1] if (r1.stdout + r1.stderr).strip() else r1.returncode, f"{time.time() - t:.0f}s")
        t = time.time()
        r2 = subprocess.run(convert + ["--mmproj", "--outtype", "f16", "--outfile", str(gguf_dir / "wingsuit-gui-owl-4b-mmproj-f16.gguf")], capture_output=True, text=True)
        log("mmproj conversion:", (r2.stdout + r2.stderr).strip().splitlines()[-1] if (r2.stdout + r2.stderr).strip() else r2.returncode, f"{time.time() - t:.0f}s")
        ok = r1.returncode == 0 and r2.returncode == 0
        if not ok:
            log((r1.stderr + r2.stderr)[-1500:])
        stage("gguf", ok=ok, files={p.name: p.stat().st_size for p in gguf_dir.iterdir()})
    except Exception as e:
        # The LoRA is a complete output on its own; the merge and conversion can be redone on any machine.
        log("GGUF conversion failed:", repr(e)[:500])
        stage("gguf", ok=False, error=repr(e)[:500])

    (Path(a.out) / "README.txt").write_text(
        "wingsuit grounding model: GUI-Owl-1.5-4B-Instruct (MIT) with a rank-%d LoRA.\n\n"
        "Serve with llama.cpp, about 5.5 GB of video memory in total:\n"
        "  llama-server --model wingsuit-gui-owl-4b-q8_0.gguf --mmproj wingsuit-gui-owl-4b-mmproj-f16.gguf \\\n"
        "    --host 127.0.0.1 --port 8078 --ctx-size 4096 --temp 0\n\n"
        "Ask with the system prompt below, the bare element description as the user text, and one screenshot\n"
        "scaled to about one megapixel. The answer is\n"
        '  <tool_call>{"name": "computer_use", "arguments": {"action": "left_click", "coordinate": [x, y]}}</tool_call>\n'
        "with x and y from 0 to 1000 relative to the screenshot.\n\n--- system prompt ---\n%s\n" % (a.lora_r, TOOL_SYSTEM))
    stage("done", files={str(p.relative_to(a.out)): p.stat().st_size for p in sorted(Path(a.out).rglob("*")) if p.is_file()})
    log("DONE", json.dumps({k: v for k, v in REPORT["stages"].items() if k in ("base", "tuned", "gguf")}, default=str)[:1500])


if __name__ == "__main__":
    try:
        main()
    except Exception as e:
        import traceback
        traceback.print_exc()
        stage("failed", error=repr(e)[:800])
        sys.exit(1)