#!/usr/bin/env python3
"""Replay the six review cases from a trusted source build, without exporting receipts."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
R4 = ROOT / "examples/evidence/e02-r4"
CASES = {
    "e02-r4": "reject",
    "candidate": "accept",
    "wrong-reference": "reject",
    "broken-recovery": "reject",
    "bounded": "accept",
    "recovery-retry": "accept",
}


def check_case(name, files):
    report = json.loads(files["report.json"])
    manifest = json.loads(files["evidence.json"])
    assert report["schema"] == "scribe-evidence-report-v1"
    assert report["manifest_sha256"] == sha256(files["evidence.json"]).hexdigest()
    assert report["actual_sha256"] == manifest["input"]["sha256"] == sha256(files["measurements.json"]).hexdigest()
    assert report["artifact_integrity"]["outcome"] == "accept"
    assert report["outcome"] == CASES[name], name
    assert report["exit_code"] == (0 if CASES[name] == "accept" else 2)
    formal = report["formal"]
    assert formal["subject"]["package_sha256"] == report["required_claim_sha256"]
    assert formal["run"]["kernel_replay"]["probe_replayed"] is True
    assert formal["run"]["receipt_scope"] == "formal_claim_only"
    assert len(formal["checks"]) == 5
    assert all(c["method"] == "kernel_replay" and c["outcome"] == "accept" for c in formal["checks"])
    if name == "e02-r4":
        checks = report["checks"]
        assert [c["outcome"] for c in checks] == ["accept"] * 7 + ["reject"]
        assert checks[-1]["check"]["id"] == "projected_100ms_budget"
        assert (checks[-1]["actual"], checks[-1]["target"]) == (153564841, 100000000)
    else:
        # test-reservation.py also checks the exact counts, words and divergent states.
        assert report["correspondence"]["outcome"] == ("reject" if name == "broken-recovery" else "accept")
        assert [c["outcome"] for c in report["checks"]] == ["reject" if name == "wrong-reference" else "accept"]


def main():
    if not __debug__:
        sys.exit("Run with Python assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path, help="new directory for review files")
    parser.add_argument("--binary", type=Path, default=ROOT / "target/release/scribe")
    args = parser.parse_args()
    binary = args.binary.resolve()
    if args.output.exists() or args.output.is_symlink():
        parser.error("output already exists")
    if not binary.is_file():
        parser.error(f"build the Scribe CLI first, missing {binary}")

    subprocess.run([sys.executable, "scripts/check-horner-refinement.py"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory() as tmp:
        reports = Path(tmp) / "reports"
        subprocess.run([sys.executable, "scripts/test-reservation.py", "--with-lean",
                        "--binary", binary, "--reports", reports], cwd=ROOT, check=True)
        r4 = subprocess.run([binary, "evidence", "verify", R4, "--format", "json",
                             "--claim", "examples/claims/reservation.json",
                             "--root", ".", "--lake-dir", "lean"],
                            cwd=ROOT, stdout=subprocess.PIPE, timeout=300)
        if r4.returncode != 2:
            sys.exit(f"R4 expected a rejected budget (exit 2), got {r4.returncode}")
        cases = {}
        for name in CASES:
            src = R4 if name == "e02-r4" else reports / name
            files = {f: (src / f).read_bytes() for f in ("evidence.json", "measurements.json")}
            files["report.json"] = r4.stdout if name == "e02-r4" else (reports / f"{name}.json").read_bytes()
            check_case(name, files)
            cases[name] = files

    # Only export the allowlisted files after every verdict and binding checks out.
    args.output.mkdir()
    for name, files in cases.items():
        folder = args.output / name
        folder.mkdir()
        for filename, data in files.items():
            (folder / filename).write_bytes(data)
        print(f"PASS {name} ({CASES[name]})")


if __name__ == "__main__":
    main()
