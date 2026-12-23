#!/usr/bin/env python3
"""Check claim coverage against a real bundled proof. Build scribe-cli first."""
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile

repo = Path(__file__).resolve().parents[1]
binary = repo / "target/debug/scribe"
source = repo / "examples/claims/range-check-8bit.json"


def coverage(path, receipt, error=None):
    command = [binary, "claim", "coverage", "--package", path,
               "--root", repo, "--lake-dir", repo / "lean", "--format", "json",
               "--receipt-out", receipt]
    result = subprocess.run(command, cwd=repo, capture_output=True, text=True, timeout=300)
    if error is not None:
        assert result.returncode == 3 and not result.stdout, result
        assert not receipt.exists()
        assert error in result.stderr, result.stderr
        return
    assert result.returncode == 0, result.stderr
    report = json.loads(result.stdout)
    assert report["run"]["receipt_sha256"] == hashlib.sha256(receipt.read_bytes()).hexdigest()
    sealed = json.loads(receipt.read_text())["sealed_package"]
    assert report["subject"]["package_sha256"] == sealed["package_sha256"]
    assert sealed["package"]["propositions"] == json.loads(path.read_text())["propositions"]
    return report


package = json.loads(source.read_text())
with tempfile.TemporaryDirectory() as tmp:
    report = coverage(source, Path(tmp) / "receipt.json")
assert report["schema"] == "scribe-claim-coverage-v1"
assert report["artifact_integrity"]["outcome"] == "accept"
assert report["subject"]["revision_provenance"] == "unverified"
assert report["subject"]["declared_revision"] == package["source_revision"]
assert report["subject"]["artifacts"] == package["artifacts"]
assert report["subject"]["parameters"] == package["parameters"]
assert report["run"]["kernel_replay"]["probe_replayed"] is True
assert report["run"]["toolchain"] == package["toolchain"]
assert report["checker"]["version"] and report["assumptions"]
assert len(report["checks"]) == len(package["propositions"]) == 4
for index, (check, theorem) in enumerate(zip(report["checks"], package["propositions"])):
    for key in ["declaration", "statement", "artifact_id", "axioms"]:
        assert check[key] == theorem[key], check
    assert check["artifact_sha256"] == package["artifacts"][theorem["artifact_id"]]["sha256"]
    assert check["evidence_pointer"] == f"/sealed_package/package/propositions/{index}"
    assert check["declared_trust"] == theorem["trust"]
    assert check["method"] == "kernel_replay" and check["outcome"] == "accept"
    assert check["coverage"] == "checked" and "Unmeasured" in check["discrimination"]
gaps = {gap["scope"]: gap for gap in report["gaps"]}
for scope in ["intended specification", "implementation correspondence", "serialization",
              "compiled executable", "hardware execution", "revision provenance"]:
    assert gaps[scope]["coverage"] == "unverified" and gaps[scope]["reason"], gaps
print("PASS four range-check declarations and coverage gaps", flush=True)

with tempfile.TemporaryDirectory() as tmp:
    path = Path(tmp) / "changed.json"
    package["propositions"][0]["statement"] = "False"
    path.write_text(json.dumps(package))
    receipt = Path(tmp) / "rejected.json"
    coverage(path, receipt, "does not match theorem type")
    package = json.loads(source.read_text())
    package["artifacts"]["proof"]["sha256"] = "0" * 64
    path.write_text(json.dumps(package))
    coverage(path, receipt, "SHA-256 mismatch")
    print("PASS coverage withheld on statement and artifact mismatch", flush=True)

with tempfile.TemporaryDirectory() as tmp:
    path = Path(tmp) / "claim.json"
    package = json.loads(source.read_text())
    package["propositions"][0]["trust"] = "unchecked"
    path.write_text(json.dumps(package))
    report = coverage(path, Path(tmp) / "verified.json")
    check = report["checks"][0]
    assert check["declared_trust"] == "unchecked" and check["method"] == "kernel_replay"
    assert check["outcome"] == "accept" and report["run"]["receipt_scope"] == "formal_claim_only"
    package["propositions"][0]["trust"] = "native_decide"
    path.write_text(json.dumps(package))
    coverage(path, Path(tmp) / "native.json", "native_decide claims are not supported")
    print("PASS declared trust stays independent of actual kernel replay")
    for name in ("parameters", "artifacts"):
        doc = json.loads(source.read_text())
        key = next(iter(doc[name]))
        escaped = '"\\u%04x%s"' % (ord(key[0]), key[1:])
        entry = json.dumps(doc[name][key])
        raw = json.dumps(doc)
        marker = json.dumps(name) + ": {"
        path.write_text(raw.replace(marker, marker + escaped + ": " + entry + ", ", 1))
        assert json.loads(path.read_text()) == doc
        result = subprocess.run([binary, "claim", "seal", "--package", path, "--root", repo],
                                capture_output=True, text=True, timeout=30)
        assert result.returncode == 3 and not result.stdout and "duplicate claim map key" in result.stderr
    print("PASS duplicate parameter and artifact keys rejected before sealing")
