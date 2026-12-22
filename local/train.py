#!/usr/bin/env python3
"""LoRA fine-tuning of LFM3-Omni-2B on wingsuit's text-only skills.

Follows Liquid AI's own recipe for this model (cookbook notebook
lfm3_omni_sft_with_transformers): the language model is adapted with LoRA on
its attention, convolution and MLP projections; vision and audio stay frozen;
the loss covers the assistant's answer only.

Usage: train.py --model DIR --data train.jsonl --out runs/name [--epochs 2]
Leaves runs/name/lora (the adapter) and, with --merge, runs/name/merged.
"""
import argparse
import json
import os
import time

import torch
from peft import LoraConfig, get_peft_model
from transformers import AutoModelForMultimodalLM, AutoProcessor, Trainer, TrainingArguments, set_seed


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--model", required=True)
    ap.add_argument("--data", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--epochs", type=float, default=2.0)
    ap.add_argument("--batch", type=int, default=8)
    ap.add_argument("--accum", type=int, default=2)
    ap.add_argument("--lr", type=float, default=2e-4)
    ap.add_argument("--limit", type=int, default=0)
    ap.add_argument("--merge", action="store_true")
    ap.add_argument("--seed", type=int, default=0)
    a = ap.parse_args()
    set_seed(a.seed)
    os.makedirs(a.out, exist_ok=True)

    model = AutoModelForMultimodalLM.from_pretrained(a.model, dtype=torch.bfloat16, device_map="cuda", trust_remote_code=True)
    processor = AutoProcessor.from_pretrained(a.model, trust_remote_code=True)
    header = processor.tokenizer("<|im_start|>assistant\n<think></think>", add_special_tokens=False)["input_ids"]

    def answer_start(ids):
        n = len(header)
        return max(i for i in range(len(ids) - n + 1) if ids[i : i + n] == header) + n

    def collate(rows):
        batch = processor.apply_chat_template([r["messages"] for r in rows], tokenize=True, return_dict=True, return_tensors="pt", processor_kwargs={"padding": True})
        labels = torch.full_like(batch["input_ids"], -100)
        for i, ids in enumerate(batch["input_ids"].tolist()):
            start = answer_start(ids)
            labels[i, start:] = batch["input_ids"][i, start:]
        labels[batch["attention_mask"] == 0] = -100
        batch["labels"] = labels
        return batch

    rows = [json.loads(line) for line in open(a.data)]
    if a.limit:
        rows = rows[: a.limit]
    sample = collate(rows[:2])
    supervised = [processor.tokenizer.decode(ids[lab != -100]) for ids, lab in zip(sample["input_ids"], sample["labels"])]
    # The answer, then the end-of-turn token the model must learn to emit.
    for got, row in zip(supervised, rows[:2]):
        want = row["messages"][-1]["content"]
        assert got.startswith(want) and got[len(want):].strip() == "<|im_end|>", (got, want)
    print(f"{len(rows)} examples; a pair is {tuple(sample['input_ids'].shape)} tokens", flush=True)

    model = get_peft_model(model, LoraConfig(
        r=16, lora_alpha=32, lora_dropout=0.05, bias="none",
        target_modules=r"model\.language_model\..*\.(q_proj|k_proj|v_proj|o_proj|in_proj|out_proj|w1|w2|w3)",
        task_type="CAUSAL_LM",
    ))
    model.print_trainable_parameters()

    args = TrainingArguments(
        output_dir=os.path.join(a.out, "trainer"),
        num_train_epochs=a.epochs,
        per_device_train_batch_size=a.batch,
        gradient_accumulation_steps=a.accum,
        learning_rate=a.lr,
        lr_scheduler_type="cosine",
        warmup_steps=20,
        weight_decay=0.01,
        logging_steps=10,
        save_strategy="no",
        bf16=True,
        gradient_checkpointing=True,
        gradient_checkpointing_kwargs={"use_reentrant": False},
        remove_unused_columns=False,
        dataloader_num_workers=0,
        report_to="none",
        seed=a.seed,
    )
    trainer = Trainer(model=model, args=args, train_dataset=rows, data_collator=collate)
    started = time.time()
    trainer.train()
    print(f"trained in {(time.time() - started) / 60:.1f} min; peak GPU memory {torch.cuda.max_memory_reserved() / 1e9:.1f} GB", flush=True)

    lora_dir = os.path.join(a.out, "lora")
    trainer.model.save_pretrained(lora_dir)
    print("adapter saved to", lora_dir, flush=True)
    if a.merge:
        merged_dir = os.path.join(a.out, "merged")
        trainer.model.merge_and_unload().save_pretrained(merged_dir)
        processor.save_pretrained(merged_dir)
        print("merged model saved to", merged_dir, flush=True)


if __name__ == "__main__":
    main()