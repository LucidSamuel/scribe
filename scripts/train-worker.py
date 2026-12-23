#!/usr/bin/env python3
"""Train the small character predictor used by the CPU worker. No downloads."""
import argparse
import hashlib
import json
from pathlib import Path
import re

import torch
from torch import nn

ROOT = Path(__file__).resolve().parents[1]
ALPHABET = " abcdefghijklmnopqrstuvwxyz"
PROMPTS = ["the proo", "check th", "the mode", "the veri", "an input", "recorded", "compute ", "the trac"]


def dataset(section):
    paths = sorted((ROOT / "book/src" / section).glob("*.md"))
    text = re.sub("[^a-z]+", " ", " ".join(p.read_text(encoding="utf-8") for p in paths).lower())
    ids = torch.tensor([ALPHABET.index(c) for c in text])
    rows = ids.unfold(0, 9, 1)
    x = nn.functional.one_hot(rows[:, :8], 27).flatten(1).float()
    return x, rows[:, 8], hashlib.sha256(text.encode()).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    torch.set_num_threads(1)
    torch.use_deterministic_algorithms(True)
    torch.manual_seed(610)
    x, y, train_hash = dataset("guide")
    test, labels, test_hash = dataset("architecture")
    net = nn.Sequential(nn.Linear(216, 64), nn.ReLU(), nn.Linear(64, 27))
    opt = torch.optim.Adam(net.parameters(), lr=0.01)
    for _ in range(12):
        for batch in torch.randperm(len(y)).split(256):
            opt.zero_grad()
            nn.functional.cross_entropy(net(x[batch]), y[batch]).backward()
            opt.step()

    with torch.inference_mode():
        def quant(t, scale):
            return (t * scale).round().to(torch.int64)
        hidden, output = net[0], net[2]
        w = quant(hidden.weight, 64).clamp(-127, 127)
        b = quant(hidden.bias, 64)
        v = quant(output.weight, 64).clamp(-127, 127)
        c = quant(output.bias, 4096)
        # Every intermediate here is an integer exactly representable in float64.
        scores = (test.double() @ w.double().T + b).relu() @ v.double().T + c
        print(json.dumps(dict(torch=str(torch.__version__), train_rows=len(y), test_rows=len(labels),
                              train_sha256=train_hash, test_sha256=test_hash,
                              majority_correct=int((labels == y.mode().values).sum()),
                              float_correct=int((net(test).argmax(1) == labels).sum()),
                              integer_correct=int((scores.argmax(1) == labels).sum()))))
    plan = dict(schema="scribe-char-mlp-v1", prompts=PROMPTS, steps=8,
                worker_sha256=hashlib.sha256((ROOT / "scripts/inference_worker.py").read_bytes()).hexdigest(),
                hidden=w.tolist(), hidden_bias=b.tolist(), output=v.tolist(), output_bias=c.tolist())
    with args.output.open("x") as f:
        json.dump(plan, f, separators=(",", ":"))
        f.write("\n")


if __name__ == "__main__":
    main()
