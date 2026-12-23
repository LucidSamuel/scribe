#!/usr/bin/env python3
"""Exercise the data-only CLI. Use --with-lean to replay the mixed R4 example too."""
import argparse
from copy import deepcopy
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile

from r4_reference import peaks

ROOT = Path(__file__).resolve().parents[1]
EXAMPLES = ROOT / "examples/evidence"


def run(directory, code, *flags):
    result = subprocess.run(
        [ROOT / "target/debug/scribe", "evidence", "verify", directory, "--format", "json", *flags],
        cwd=ROOT, timeout=300, capture_output=True, text=True,
    )
    assert result.returncode == code, (result.stderr, result.stdout)
    if code == 3:
        assert not result.stdout
        return None
    report = json.loads(result.stdout)
    assert report["exit_code"] == code
    assert report["outcome"] == ["accept", "undetermined", "reject"][code]
    assert report["schema"] == "scribe-evidence-report-v1"
    assert report["manifest_sha256"] == hashlib.sha256((directory / "evidence.json").read_bytes()).hexdigest()
    for check in [*report["checks"], report["artifact_integrity"]]:
        assert "Unmeasured" in check["discrimination"]
        assert check["coverage"] == ("unverified" if check["outcome"] == "undetermined" else "checked")
    return report


def latency(root):
    example = EXAMPLES / "latency"
    m = json.loads((example / "evidence.json").read_bytes())
    inputs = root / "measurements.json"
    manifest = root / "evidence.json"
    check, = m["checks"]

    def pin(**values):
        inputs.write_text(json.dumps({"source": "synthetic", **values}))
        m["input"]["sha256"] = hashlib.sha256(inputs.read_bytes()).hexdigest()

    def verify(code):
        manifest.write_text(json.dumps(m))
        return run(root, code)

    assert run(example, 0)["checks"][0]["actual"] == 480
    assert verify(1)["artifact_integrity"]["outcome"] == "undetermined"
    pin(layers=16)
    assert verify(1)["checks"][0]["actual"] is None
    pin(layers=2**63, ms_per_layer=30)
    assert verify(1)["checks"][0]["outcome"] == "undetermined"
    pin(layers=16, ms_per_layer=30)
    check["expected"] = 481
    assert verify(2)["checks"][0]["actual"] == 480
    check["expected"] = 480
    check["unit"] = "us"
    assert verify(2)["checks"][0]["outcome"] == "reject"
    check["unit"] = "ms"
    check["operation"] = "no_such_operation"
    assert verify(1)["checks"][0]["method"] == "unsupported"
    check["operation"] = "serialized_latency"
    m["checks"].append(dict(check))
    verify(3)
    m["checks"].pop()
    m["script"] = "exit 0"
    verify(3)
    del m["script"]
    pin(layers=16, ms_per_layer=30, frame_bytes=[1], projection={"fixed_ns": 10},
        comparison={"output": [1]})
    m["checks"].extend([
        {"id": "p", "operation": "projected_latency", "unit": "ns", "expected": 1},
        {"id": "q", "operation": "word_mismatches", "unit": "words", "expected": 0},
    ])
    assert [r["outcome"] for r in verify(1)["checks"]] == ["accept", "undetermined", "undetermined"]
    del m["checks"][1:]
    inputs.write_bytes(b"not even JSON")
    stale = verify(2)
    assert stale["artifact_integrity"]["outcome"] == "reject"
    assert stale["checks"][0]["outcome"] == "undetermined"
    outside = root.parent / "outside.json"
    outside.write_bytes(inputs.read_bytes())
    inputs.unlink()
    inputs.symlink_to(outside)
    for path in ["measurements.json", "../outside.json", str(outside)]:
        m["input"]["path"] = path
        assert verify(2)["artifact_integrity"]["outcome"] == "reject"
    print("PASS latency, incomplete inputs, overflow, unknown operation, digest and containment")


def completeness(root):
    # Re-pin mutations so it is the contract, not stale input integrity, that fails.
    folder = EXAMPLES / "e02-r4"
    source = json.loads((folder / "measurements.json").read_bytes())
    manifest = json.loads((folder / "evidence.json").read_bytes())
    manifest.pop("claim_id")
    manifest.pop("claim_sha256")
    manifest["checks"].pop()  # isolate from the deliberately failing budget
    manifest["experiment"] = "synthetic completeness controls"
    source["source"] = "synthetic"

    def verify(data, code, spec=manifest):
        raw = json.dumps(data).encode()
        (root / "measurements.json").write_bytes(raw)
        spec["input"]["sha256"] = hashlib.sha256(raw).hexdigest()
        (root / "evidence.json").write_text(json.dumps(spec))
        report = run(root, code)
        if report:
            assert report["artifact_integrity"]["outcome"] == "accept"
            return report["checks"]

    verify(source, 0)
    for name, change, index in [
        ("paired truncation", lambda d, r: r.__delitem__(slice(1, None)), 0),
        ("omission", lambda d, r: r.pop(12), 0),
        ("extra false", lambda d, r: r.append(dict(r[-1], oracle_match=False)), 1),
        ("duplicate", lambda d, r: r.__setitem__(1, r[0]), 0),
        ("permutation", lambda d, r: r.reverse(), 0),
        ("wrong history", lambda d, r: r[1].update(history=1), 0),
        ("wrong epoch", lambda d, r: r[1].update(epoch=500128), 0),
        ("both vectors empty", lambda d, r: r[0].update(output=[], reference=[]), 0),
        ("unequal vectors", lambda d, r: r[0].update(reference=[]), 0),
        ("false flag", lambda d, r: r[43].update(oracle_match=False), 1),
        ("missing flag", lambda d, r: r[43].pop("oracle_match"), 1),
        ("missing timing", lambda d, r: r[43].pop("host_ns"), 2),
        ("short loopback", lambda d, r: d["loopback_ns"].pop(), 3),
        ("extra frame", lambda d, r: d["frame_bytes"].append(0), 5),
    ]:
        data = deepcopy(source)
        change(data, data["observations"])
        rows = verify(data, 2)
        assert rows[index]["outcome"] == "reject", name
        if index < 3:
            assert rows[3]["outcome"] == "accept", name
    verify(dict(source, oracle_match=[]), 3)
    for field, value in [("epochs_per_history", 0), ("histories", 2**63),
                         ("first_epoch", 2**64 - 1), ("first_history", 2**64 - 1),
                         ("words_per_epoch", 2**63), ("encoding", "float")]:
        spec = deepcopy(manifest)
        spec["population"][field] = value
        verify(source, 3, spec)
    print("PASS pinned R4 population, order, dimensions, flags, timing and overflow controls")

    # An explicit count works on older flat fixtures too. An all-match check
    # must reject an extra false even when the number of successes is correct.
    flat = deepcopy(manifest)
    del flat["population"]
    flat["checks"] = flat["checks"][:2]
    del flat["checks"][1]["expected_samples"]
    data = dict(source="synthetic", oracle_match=[True] * 128,
                comparison=dict(output=[0] * 128, reference=[0] * 128))
    verify(data, 0, flat)
    data["oracle_match"].append(False)
    assert verify(data, 2, flat)[1]["actual"] == 128
    flat["checks"][1]["operation"] = "reported_matches"
    verify(data, 0, flat)
    data["comparison"] = dict(output=[1], reference=[1])
    assert verify(data, 2, flat)[0]["sample_count"] == 1
    flat["checks"][0].pop("expected_samples")
    verify(data, 0, flat)
    print("PASS explicit counts and all-match semantics, legacy comparisons preserved")

    spec = deepcopy(manifest)
    spec["checks"] = spec["checks"][:1]
    values = [0, 1, 2**53 + 1, 2**64, 2**127 - 1, 2**127, 2**128 - 1]
    words = [f"{v:032x}" for v in values]
    spec["population"].update(histories=1, epochs_per_history=1, words_per_epoch=len(words))
    spec["checks"][0]["expected_samples"] = len(words)
    row = dict(history=0, epoch=500000, output=words.copy(), reference=words)
    data = dict(source="synthetic", observations=[row])
    for encoding in ("i128_hex_be", "u128_hex_be"):
        spec["population"]["encoding"] = encoding
        assert verify(data, 0, spec)[0]["sample_count"] == len(words)
        row["output"][-1] = "f" * 31 + "e"
        assert verify(data, 2, spec)[0]["actual"] == 1
        row["output"][-1] = words[-1]
    for bad in ["0" * 31, "1" * 33, "F" * 32, "0x" + "0" * 30, "g" * 32, "-" + "1" * 31]:
        row["output"][0] = row["reference"][0] = bad
        verify(data, 2, spec)
    row["output"][0] = 0
    verify(data, 3, spec)
    print("PASS canonical signed and unsigned 128-bit boundaries and malformed words")


def check_receipt(report, path):
    raw = path.read_bytes()
    formal = report["formal"]
    assert formal["run"]["receipt_scope"] == "formal_claim_only"
    assert hashlib.sha256(raw).hexdigest() == formal["run"]["receipt_sha256"]
    assert not path.stat().st_mode & 0o077
    receipt = json.loads(raw)
    assert receipt["sealed_package"]["package_sha256"] == formal["subject"]["package_sha256"]
    for index, check in enumerate(formal["checks"]):
        pointer = check["evidence_pointer"]
        assert pointer == f"/sealed_package/package/propositions/{index}"
        value = receipt
        for key in pointer.split("/")[1:]:
            value = value[int(key)] if isinstance(value, list) else value[key]
        assert check["declared_trust"] == value["trust"] and check["method"] == "kernel_replay"
        for field in ("declaration", "statement", "artifact_id", "axioms"):
            assert check[field] == value[field]
    print("PASS private same-run receipt digest and all theorem pointers")


def mixed(with_lean, receipt):
    folder = EXAMPLES / "e02-r4"
    record = json.loads((folder / "measurements.json").read_bytes())
    rows = record["observations"]
    assert [r["reference"] for r in rows] == [[f"{x:032x}"] for x in peaks() for _ in range(2)]
    assert [(r["history"], r["epoch"]) for r in rows] == [(i // 2, 500000 + i) for i in range(128)]
    assert len(record["loopback_ns"]) == 32
    flags = ["--claim", "examples/claims/reservation.json", "--root", ".", "--lake-dir", "lean"] if with_lean else []
    if with_lean:
        flags.extend(["--receipt-out", receipt])
    report = run(folder, 2, *flags)
    assert report["observation_count"] == 128
    assert [r["sample_count"] for r in report["checks"]] == [128, 128, 128, 32, 112, 112, 112, 112]
    assert [c["actual"] for c in report["checks"]] == [
        0, 128, 39027189, 23108624, 112, 34560512, 153564841, 153564841,
    ]
    assert [c["outcome"] for c in report["checks"]] == ["accept"] * 7 + ["reject"]
    assert report["checks"][-1]["target"] == 100000000
    if with_lean:
        check_receipt(report, receipt)
        original = receipt.read_bytes()
        run(folder, 3, *flags)
        assert receipt.read_bytes() == original
        formal = report["formal"]
        assert formal["run"]["kernel_replay"]["probe_replayed"]
        assert [c["outcome"] for c in formal["checks"]] == ["accept"] * 5
        assert formal["subject"]["package_sha256"] == report["required_claim_sha256"]
        # Explicit proof replay stays independent of failed input integrity.
        with tempfile.TemporaryDirectory() as tmp:
            bad = Path(tmp)
            (bad / "evidence.json").write_bytes((folder / "evidence.json").read_bytes())
            (bad / "measurements.json").write_bytes(b"{}")
            path = bad / "claim-only.json"
            mismatch = run(bad, 2, *flags[:-1], path)
            assert mismatch["artifact_integrity"]["outcome"] == "reject"
            assert all(row["outcome"] == "undetermined" for row in mismatch["checks"])
            assert [row["outcome"] for row in mismatch["formal"]["checks"]] == ["accept"] * 5
            check_receipt(mismatch, path)
            print("PASS formal receipt on an input mismatch cannot confer data acceptance")
    else:
        assert report["formal"] is None
        assert any(g["scope"] == "companion proof" for g in report["gaps"])
    print("PASS R4 peaks, recorded flags, measurements, frame accounting and rejected projection budget")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--with-lean", action="store_true")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp) / "package"
        root.mkdir()
        latency(root)
        strict = Path(temp) / "strict"
        strict.mkdir()
        completeness(strict)
        mixed(args.with_lean, Path(temp) / "receipt.json")
