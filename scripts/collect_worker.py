#!/usr/bin/env python3
"""Issue an independent challenge or collect one fresh, signed CPU worker run."""
import argparse
from contextlib import closing
from hashlib import sha256
import json
import os
from pathlib import Path
import platform
import secrets
import sqlite3
import stat
import sys
import tempfile
import time

from capture_worker import PLAN, WORKER, collect, write_package
from reservation_trace import output_id

DOMAIN = b"scribe/worker-capture/v1\0"
HERE = Path(__file__).resolve()


def digest(raw):
    return sha256(raw).hexdigest()


def now():
    return time.time_ns() // 1_000_000


def code():
    return {p.stem: digest(p.read_bytes()) for p in
            (HERE, WORKER, HERE.with_name("capture_worker.py"), HERE.with_name("reservation_trace.py"))}


def keygen(args):
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
    private = Ed25519PrivateKey.generate()
    args.directory.mkdir(mode=0o700)
    path = args.directory / "collector.key"
    with os.fdopen(os.open(path, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600), "wb") as f:
        f.write(private.private_bytes_raw())
    (args.directory / "collector.pub").write_text(private.public_key().public_bytes_raw().hex() + "\n")


def pins(path):
    raw = path.read_bytes()
    files = code()
    if json.loads(raw)["worker_sha256"] != files["inference_worker"]:
        raise ValueError("plan does not pin this worker")
    return dict(schema="scribe-challenge-v1", plan_sha256=digest(raw), code=files)


def challenge(args):
    encoded = args.collector_key.read_text("ascii").removesuffix("\n")
    public = bytes.fromhex(encoded)
    if len(public) != 32 or encoded != public.hex() or not 1 <= args.ttl <= 86400:
        raise ValueError("expected a lowercase public key and 1..86400 second TTL")
    issued = now()
    request = dict(**pins(args.plan), signer_sha256=digest(public), nonce=secrets.token_hex(32),
                   issued_ms=issued, expires_ms=issued + args.ttl * 1000)
    with args.file.open("x") as f:
        json.dump(request, f, indent=2)
        f.write("\n")


def worker(args):
    # This subprocess has no signing API on its input channel. Only epochs cross the pipe.
    import inference_worker as w
    w.torch.set_num_threads(1)
    raw = args.plan.read_bytes()
    plan = json.loads(raw)
    pin = digest(raw)
    files = code()
    if plan["schema"] != "scribe-char-mlp-v1" or plan["worker_sha256"] != files["inference_worker"]:
        raise ValueError("unexpected worker or plan")
    with closing(sqlite3.connect(args.database.resolve().as_uri() + "?mode=rw", uri=True)) as db:
        if db.execute("SELECT digest FROM plan").fetchall() != [(pin,)]:
            raise ValueError("ledger belongs to another plan")
        weights = [w.torch.tensor(plan[k], dtype=w.torch.int64)
                   for k in ("hidden", "hidden_bias", "output", "output_bias")]
        execution = dict(pid=os.getpid(), system=platform.system(), machine=platform.machine(),
                         python=platform.python_version(), interpreter_sha256=digest(Path(sys.executable).read_bytes()),
                         torch=str(w.torch.__version__), challenge_sha256=args.run, code=files)
        w.send(dict(worker_sha256=files["inference_worker"], plan_sha256=pin,
                    runtime=execution["torch"], execution=execution))
        for line in sys.stdin:
            epoch = json.loads(line)
            if type(epoch) is not int:
                raise ValueError("expected epoch number")
            w.send(w.infer(db, plan, f"worker-v1/{pin}/{args.run}", weights, epoch, args.owner, None))


def check_delivery(path, rows, resource):
    with closing(sqlite3.connect(path.resolve().as_uri() + "?mode=ro", uri=True)) as db:
        committed = db.execute("SELECT epoch, state, owner, payload, result FROM slots ORDER BY epoch")
        for row, (epoch, state, owner, payload, result) in zip(rows, committed, strict=True):
            expected = output_id(resource, "i128_hex_be", row["history"], epoch, row["output"])
            if (state != "spent" or owner is not None or epoch != row["epoch"] or payload != expected
                    or json.loads(result) != {k: v for k, v in row.items() if k not in ("reference", "trace")}
                    or row["trace"]["resource"] != resource
                    or row["trace"]["steps"][-1]["accepted"] != [expected]):
                raise ValueError("delivery differs from committed result")


def capture(args):
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
    raw = args.challenge.read_bytes()
    request = json.loads(raw)
    run = digest(raw)
    start = now()
    issued, expires = request["issued_ms"], request["expires_ms"]
    if (not issued <= start < expires or expires - issued > 86_400_000
            or any(request[k] != v for k, v in pins(args.plan).items())
            or len(request["nonce"]) != 64 or bytes.fromhex(request["nonce"]).hex() != request["nonce"]):
        raise ValueError("invalid challenge, plan, code or time window")
    # Exclusive destination, private working files, publish the signed subdirectory last.
    args.folder.mkdir(mode=0o700)
    with tempfile.TemporaryDirectory(dir=args.folder) as tmp:
        work = Path(tmp) / "run"
        plan, hello, rows = collect(args.plan, work, [str(HERE), "worker", "--run", run])
        execution = hello.pop("execution")
        if (execution["challenge_sha256"] != run or execution["code"] != request["code"]
                or hello["plan_sha256"] != request["plan_sha256"] or code() != request["code"]):
            raise ValueError("worker did not run the challenged sources or plan")
        check_delivery(work / "state.sqlite", rows, f"worker-v1/{hello['plan_sha256']}/{run}")
        with args.private_key.open("rb") as f:
            info = os.fstat(f.fileno())
            if not stat.S_ISREG(info.st_mode) or info.st_mode & 0o077 or info.st_uid != os.getuid():
                raise ValueError("require a private, owner-only key file")
            private = Ed25519PrivateKey.from_private_bytes(f.read(33))
        key_id = digest(private.public_key().public_bytes_raw())
        finish = now()
        if key_id != request["signer_sha256"] or not start <= finish < expires:
            raise ValueError("wrong collector or expired challenge")
        record = dict(schema="scribe-capture-v1", signer_sha256=key_id, started_ms=start,
                      finished_ms=finish, **execution)
        evidence = work / "evidence"
        manifest = write_package(evidence, plan, hello, rows, record)
        (evidence / "provenance.sig").write_text(private.sign(DOMAIN + manifest).hex() + "\n")
        (work / "state.sqlite").rename(args.folder / "state.sqlite")
        evidence.rename(args.folder / "evidence")
    print(f"Signed {len(rows)} predictions for challenge {run}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(required=True)
    keys = commands.add_parser("keygen")
    keys.add_argument("directory", type=Path)
    keys.set_defaults(func=keygen)
    issue = commands.add_parser("challenge")
    issue.add_argument("file", type=Path)
    issue.add_argument("--collector-key", type=Path, required=True)
    issue.add_argument("--ttl", type=int, default=1800, help="validity in seconds")
    issue.set_defaults(func=challenge)
    run = commands.add_parser("capture")
    run.add_argument("folder", type=Path)
    run.add_argument("--challenge", type=Path, required=True)
    run.add_argument("--private-key", type=Path, required=True)
    run.set_defaults(func=capture)
    for command in (issue, run):
        command.add_argument("--plan", type=Path, default=PLAN)
    child = commands.add_parser("worker", help="internal inference subprocess")
    child.add_argument("--run", required=True)
    child.add_argument("plan", type=Path)
    child.add_argument("database", type=Path)
    child.add_argument("--owner", required=True, type=int)
    child.set_defaults(func=worker)
    args = parser.parse_args()
    args.func(args)


if __name__ == "__main__":
    main()
