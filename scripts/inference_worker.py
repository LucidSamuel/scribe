#!/usr/bin/env python3
"""Local JSON-lines CPU worker. Its caller owns initialization and exclusive recovery."""
import argparse
import hashlib
import json
from pathlib import Path
import sqlite3
import sys
import time

import torch

from reservation_trace import output_id

ALPHABET = " abcdefghijklmnopqrstuvwxyz"


def send(value):
    print(json.dumps(value, separators=(",", ":")), flush=True)


def checkpoint(stop, stage):
    if stop == stage:
        send({"paused": stage})
        if sys.stdin.readline() != "continue\n":
            raise SystemExit(1)


def reserve(db, epoch, owner, plan):
    history, step = divmod(epoch, plan["steps"])
    if not 0 <= history < len(plan["prompts"]):
        raise ValueError("epoch outside plan")
    with db:
        db.execute("BEGIN IMMEDIATE")
        if db.execute("SELECT 1 FROM slots WHERE epoch=?", (epoch,)).fetchone():
            return None
        if step == 0:
            context = [ALPHABET.index(c) for c in plan["prompts"][history]]
        else:
            prior = db.execute("SELECT result FROM slots WHERE epoch=? AND state='spent'",
                               (epoch - 1,)).fetchone()
            if prior is None:
                return None
            prediction = json.loads(prior[0])["prediction"]
            context = prediction["context"][1:] + [prediction["token"]]
        db.execute("INSERT INTO slots(epoch,state,owner) VALUES (?,'reserved',?)", (epoch, owner))
    return history, context


def infer(db, plan, resource, weights, epoch, owner, pause):
    request = reserve(db, epoch, owner, plan)
    if request is None:
        return {"refused": epoch}
    history, context = request
    checkpoint(pause, "reserved")
    w, b, v, c = weights
    start = time.perf_counter_ns()
    with torch.inference_mode():
        features = torch.nn.functional.one_hot(torch.tensor(context), 27).flatten()
        logits = v.mv((w.mv(features) + b).relu()) + c
        token = int(logits.argmax())
        words = [f"{x % (1 << 128):032x}" for x in logits.tolist()]
    elapsed = time.perf_counter_ns() - start
    payload = output_id(resource, "i128_hex_be", history, epoch, words)
    result = dict(history=history, epoch=epoch, prediction=dict(context=context, token=token),
                  output=words, host_ns=elapsed)
    with db:
        db.execute("BEGIN IMMEDIATE")
        before = db.execute("SELECT state,owner FROM slots WHERE epoch=?", (epoch,)).fetchone()
        if before != ("reserved", owner):
            return {"refused": epoch}
        db.execute("UPDATE slots SET state='spent',owner=NULL,payload=?,result=? WHERE epoch=?",
                   (payload, json.dumps(result), epoch))
        checkpoint(pause, "uncommitted")
    checkpoint(pause, "committed")
    state, accepted, record = db.execute(
        "SELECT state,payload,result FROM slots WHERE epoch=?", (epoch,)).fetchone()
    reserved = dict(kind=before[0], owner=before[1])
    steps = [dict(seq=0, action=dict(kind="reserve", owner=owner), before=dict(kind="fresh"),
                  after=reserved, observed=[], accepted=[]),
             dict(seq=1, action=dict(kind="deliver", owner=owner, payload=payload),
                  before=reserved, after=dict(kind=state), observed=[payload], accepted=[accepted])]
    # Only expose committed data. A retry never receives the stored result a second time.
    return dict(json.loads(record), trace=dict(resource=resource, history=history, epoch=epoch, steps=steps))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("plan", type=Path)
    parser.add_argument("database", type=Path)
    parser.add_argument("--owner", type=int, required=True)
    parser.add_argument("--pause", choices=["reserved", "uncommitted", "committed"],
                        help="test barrier for the process-loss harness")
    args = parser.parse_args()
    torch.set_num_threads(1)
    raw = args.plan.read_bytes()
    plan = json.loads(raw)
    digest = hashlib.sha256(raw).hexdigest()
    code = hashlib.sha256(Path(__file__).read_bytes()).hexdigest()
    if plan["schema"] != "scribe-char-mlp-v1" or plan["worker_sha256"] != code:
        raise ValueError("worker or plan version differs")
    db = sqlite3.connect(args.database.resolve().as_uri() + "?mode=rw", uri=True, timeout=10)
    try:
        if db.execute("SELECT digest FROM plan").fetchall() != [(digest,)]:
            raise ValueError("ledger belongs to another plan")
        weights = [torch.tensor(plan[key], dtype=torch.int64)
                   for key in ("hidden", "hidden_bias", "output", "output_bias")]
        send(dict(worker_sha256=code, plan_sha256=digest, runtime=str(torch.__version__)))
        for line in sys.stdin:
            epoch = json.loads(line)
            if type(epoch) is not int:
                raise ValueError("expected epoch number")
            send(infer(db, plan, "worker-v1/" + digest, weights, epoch, args.owner, args.pause))
    finally:
        db.close()


if __name__ == "__main__":
    main()
