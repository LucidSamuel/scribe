#!/usr/bin/env python3
"""Check the offline signed example, or use --live for disposable local CPU captures."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from hashlib import sha256
import json
from pathlib import Path
import shutil
import subprocess
import tempfile

from capture_worker import PLAN, ROOT
import collect_worker as collector

FIXTURE = PLAN.parent / "authenticated"


def verify(folder, expected, trust=FIXTURE, *, plan=PLAN, ledger=None, lean=False, mode=True):
    cmd = [args.binary, "evidence", "verify", folder, "--format", "json"]
    if plan:
        cmd.extend(["--worker-plan", plan])
    if trust:
        cmd.extend(["--challenge", trust / "challenge.json", "--collector-key", trust / "collector.pub"])
        if mode:
            cmd.extend(["--replay-dir", ledger] if ledger else ["--archive"])
    if lean:
        cmd.extend(["--claim", "examples/claims/reservation.json", "--root", ".", "--lake-dir", "lean"])
    p = subprocess.run(cmd, cwd=ROOT, capture_output=True, timeout=300)
    assert p.returncode in (expected if isinstance(expected, tuple) else (expected,)), (
        expected, p.returncode, p.stderr, p.stdout[:700])
    if p.returncode == 3:
        assert not p.stdout
        return
    r = json.loads(p.stdout)
    assert r["exit_code"] == p.returncode
    assert r["outcome"] == ["accept", "undetermined", "reject"][p.returncode]
    if lean:
        assert len(r["formal"]["checks"]) == 5 and all(c["outcome"] == "accept" for c in r["formal"]["checks"])
        assert r["correspondence"]["lean_steps"] == 128
    return r


def offline(tmp):
    original = FIXTURE / "evidence"
    challenge = json.loads((FIXTURE / "challenge.json").read_bytes())
    assert challenge["code"] == collector.code()
    assert challenge["plan_sha256"] == sha256(PLAN.read_bytes()).hexdigest()
    for _ in range(2):
        report = verify(original, 0 if args.with_lean else 1, lean=args.with_lean)
        p = report["provenance"]
        assert p["mode"] == "archive" and p["authentication"]["outcome"] == "accept"
        assert p["freshness"]["outcome"] == "undetermined"
        assert report["worker"]["logits_checked"] == 1728
        assert report["correspondence"]["recorded_acceptances"] == 64
    assert verify(original, 1, None)["provenance"]["authentication"]["outcome"] == "undetermined"
    assert verify(original, 1, plan=None)["worker"]["outcome"] == "undetermined"
    assert verify(original, 1, mode=False)["provenance"]["mode"] == "unspecified"
    assert verify(PLAN.parent / "recorded", 2)["provenance"]["authentication"]["outcome"] == "reject"
    print("PASS repeat archive, missing trust, absent plan, unset mode and unsigned substitution", flush=True)
    folder = shutil.copytree(original, tmp / "package")
    sig = folder / "provenance.sig"
    valid = sig.read_bytes()
    sig.unlink()
    verify(folder, 2)
    sig.symlink_to(original / sig.name)
    verify(folder, 3)
    sig.unlink()
    for raw in (valid.upper(), valid + b"\n", valid[:-3], b"z" * 128,
                f"{int(valid,16)^1:0128x}".encode()):
        sig.write_bytes(raw)
        assert verify(folder, 2)["provenance"]["authentication"]["outcome"] == "reject"
    sig.write_bytes(valid)
    key = tmp / "collector.pub"
    request = tmp / "challenge.json"
    request.write_bytes((FIXTURE / request.name).read_bytes())
    key.write_text("00" * 32)
    verify(folder, 2, tmp)
    key.write_bytes((FIXTURE / key.name).read_bytes())
    request.write_bytes(request.read_bytes() + b" ")
    verify(folder, 2, tmp)
    shutil.copy(key, folder)
    shutil.copy(request, folder)
    verify(folder, 3, folder)
    plan = tmp / "other.json"
    plan.write_bytes(PLAN.read_bytes() + b" ")
    verify(folder, 2, plan=plan)
    print("PASS missing, linked and five invalid signatures, foreign key, altered challenge, embedded trust and wrong plan")
    manifest = folder / "evidence.json"
    raw = manifest.read_bytes()
    manifest.write_bytes(raw + b" ")
    verify(folder, 2)
    obj = json.loads(raw)
    obj["provenance"]["pid"] += 1
    manifest.write_text(json.dumps(obj))
    verify(folder, 2)
    del obj["provenance"]
    manifest.write_text(json.dumps(obj))
    verify(folder, 3)
    manifest.write_bytes(raw)
    data = folder / "measurements.json"
    values = json.loads(data.read_bytes())
    values["observations"][0]["host_ns"] += 1
    data.write_text(json.dumps(values))
    assert verify(folder, 2)["artifact_integrity"]["outcome"] == "reject"
    obj = json.loads(raw)
    obj["input"]["sha256"] = sha256(data.read_bytes()).hexdigest()
    manifest.write_text(json.dumps(obj))
    report = verify(folder, 2, lean=args.with_lean)
    assert report["worker"]["outcome"] == report["artifact_integrity"]["outcome"] == "accept"
    assert report["provenance"]["authentication"]["outcome"] == "reject"
    print("PASS manifest edits, stripped record and rehashed timing substitution with unchanged logits")


def live(tmp):
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
    from unittest.mock import patch
    from types import SimpleNamespace
    keys = tmp / "keys"
    collector.keygen(SimpleNamespace(directory=keys))
    path = keys / "collector.key"
    assert path.stat().st_mode & 0o077 == 0
    key = Ed25519PrivateKey.from_private_bytes(path.read_bytes())
    ledger = tmp / "ledger"
    ledger.mkdir(mode=0o700)

    def run(name):
        trust = tmp / name
        trust.mkdir()
        public = Path(shutil.copy(keys / "collector.pub", trust))
        challenge = trust / "challenge.json"
        collector.challenge(SimpleNamespace(file=challenge, plan=PLAN, collector_key=public, ttl=1800))
        config = SimpleNamespace(folder=trust / "run", challenge=challenge, plan=PLAN, private_key=path)
        collector.capture(config)
        folder = config.folder / "evidence"
        key.public_key().verify(bytes.fromhex((folder / "provenance.sig").read_text()),
                                collector.DOMAIN + (folder / "evidence.json").read_bytes())
        try:
            collector.capture(config)
        except FileExistsError:
            pass
        else:
            raise AssertionError("overwrote a run")
        return folder, trust

    a, first = run("first")
    b, second = run("second")
    rows, other = [json.loads((p / "measurements.json").read_bytes())["observations"] for p in (a, b)]
    assert len(rows) == len(other) == 64
    for x, y in zip(rows, other):
        assert x["output"] == y["output"] and x["prediction"] == y["prediction"]
        assert x["trace"]["steps"][-1]["accepted"] != y["trace"]["steps"][-1]["accepted"]
    print("PASS two signatures, same 1728 logits, all 64 delivery labels changed, no overwrite", flush=True)
    verify(a, 2, second, ledger=ledger)
    verify(a, 1, first, ledger=ledger)
    bad = shutil.copytree(a, tmp / "bad")
    manifest = bad / "evidence.json"

    def sign(obj):
        manifest.write_text(json.dumps(obj))
        signature = key.sign(collector.DOMAIN + manifest.read_bytes())
        (bad / "provenance.sig").write_text(signature.hex())

    for field, value in (("finished_ms", 0), ("torch", "different"), ("pid", 0),
                         ("interpreter_sha256", "invalid"), ("schema", "unknown")):
        obj = json.loads((a / "evidence.json").read_bytes())
        obj["provenance"][field] = value
        sign(obj)
        verify(bad, 2, first, ledger=ledger)
    obj = json.loads((a / "evidence.json").read_bytes())
    obj["provenance"]["code"]["collect_worker"] = "0" * 64
    sign(obj)
    verify(bad, 2, first, ledger=ledger)
    obj = json.loads((a / "evidence.json").read_bytes())
    values = json.loads((a / "measurements.json").read_bytes())
    values["observations"][0]["prediction"]["token"] ^= 1
    data = bad / "measurements.json"
    data.write_text(json.dumps(values))
    obj["input"]["sha256"] = sha256(data.read_bytes()).hexdigest()
    sign(obj)
    invalid = verify(bad, 2, first, ledger=ledger, lean=True)
    assert invalid["provenance"]["authentication"]["outcome"] == "accept"
    assert invalid["worker"]["outcome"] == "reject"
    # Validly signed second-run data with the first challenge and identical predictions.
    data.write_bytes((b / "measurements.json").read_bytes())
    obj["input"]["sha256"] = sha256(data.read_bytes()).hexdigest()
    sign(obj)
    swapped = verify(bad, 2, first, ledger=ledger)
    assert swapped["provenance"]["authentication"]["outcome"] == swapped["worker"]["outcome"] == "accept"
    assert swapped["correspondence"]["outcome"] == "reject"
    assert not list(ledger.iterdir())
    print("PASS 6 inconsistent signed statements, signed incorrect prediction and swapped run, zero nonce burns",
          flush=True)
    with ThreadPoolExecutor(max_workers=2) as pool:
        reports = list(pool.map(lambda _: verify(a, (0, 2), first, ledger=ledger, lean=True), range(2)))
    assert sorted(r["exit_code"] for r in reports) == [0, 2]
    for r in reports:
        assert r["provenance"]["authentication"]["outcome"] == "accept"
        assert r["provenance"]["freshness"]["outcome"] == r["outcome"]
    replay = verify(a, 2, first, ledger=ledger, lean=True)
    assert "already consumed" in replay["provenance"]["freshness"]["reason"]
    accepted = verify(b, 0, second, ledger=ledger, lean=True)
    assert len(list(ledger.iterdir())) == 2
    for trust, run_dir in ((first, a), (second, b)):
        nonce = json.loads((trust / "challenge.json").read_bytes())["nonce"]
        assert (ledger / (nonce + ".used")).read_text().strip() == sha256((run_dir / "evidence.json").read_bytes()).hexdigest()
    print("PASS concurrent CLI reviewers split 1 accept / 1 reject, repeat rejected, distinct run accepted", flush=True)
    # Simulate an earlier collector clock. The verifier uses its actual wall clock.
    with patch.object(collector, "now", return_value=collector.now() - 3_600_000):
        old, previous = run("expired")
    expired = verify(old, 2, previous, ledger=ledger, lean=True)
    assert "expired" in expired["provenance"]["freshness"]["reason"]
    verify(old, 0, previous, lean=True)
    assert len(list(ledger.iterdir())) == 2
    print("PASS simulated old capture rejected live, accepted for historical replay")
    # Reject invalid capture requests before launching a child.
    request = json.loads((first / "challenge.json").read_bytes())
    request["code"]["collect_worker"] = "0" * 64
    changed = tmp / "changed.json"
    changed.write_text(json.dumps(request))
    for challenge in (changed, previous / "challenge.json"):
        config = SimpleNamespace(folder=tmp / "unused", challenge=challenge, plan=PLAN, private_key=path)
        try:
            collector.capture(config)
        except ValueError as e:
            assert "invalid challenge" in str(e)
        else:
            raise AssertionError("accepted invalid challenge")
        assert not config.folder.exists()
    print("PASS pre-launch expiry and source mismatch")
    if args.reports:
        args.reports.mkdir()
        for label, report in zip(("race-a", "race-b", "replay", "second", "expired", "incorrect", "swapped"),
                                 [*reports, replay, accepted, expired, invalid, swapped]):
            (args.reports / (label + ".json")).write_text(json.dumps(report, indent=2) + "\n")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run with assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/scribe")
    parser.add_argument("--with-lean", action="store_true")
    parser.add_argument("--live", action="store_true", help="requires PyTorch, cryptography and Lean")
    parser.add_argument("--reports", type=Path, help="new directory for live verifier reports")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as temp:
        (live if args.live else offline)(Path(temp))
