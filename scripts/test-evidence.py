#!/usr/bin/env python3
"""Exercise the data-only CLI. Use --with-lean to replay the mixed R4 example too."""
import argparse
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


def mixed(with_lean):
    folder = EXAMPLES / "e02-r4"
    record = json.loads((folder / "measurements.json").read_bytes())
    assert record["comparison"]["reference"] == [x for x in peaks() for _ in range(2)]
    assert len(record["oracle_match"]) == len(record["host_ns"]) == 128
    assert len(record["loopback_ns"]) == 32
    flags = ["--claim", "examples/claims/reservation.json", "--root", ".", "--lake-dir", "lean"] if with_lean else []
    report = run(folder, 2, *flags)
    assert [c["actual"] for c in report["checks"]] == [
        0, 128, 39027189, 23108624, 112, 34560512, 153564841, 153564841,
    ]
    assert [c["outcome"] for c in report["checks"]] == ["accept"] * 7 + ["reject"]
    assert report["checks"][-1]["target"] == 100000000
    if with_lean:
        formal = report["formal"]
        assert formal["run"]["kernel_replay"]["probe_replayed"]
        assert [c["outcome"] for c in formal["checks"]] == ["accept"] * 4
        assert formal["subject"]["package_sha256"] == report["required_claim_sha256"]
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
    mixed(args.with_lean)
