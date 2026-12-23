#!/usr/bin/env python3
"""Replay the same external theorem alongside independently checked ledger costs."""
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile

repo = Path(__file__).resolve().parents[1]
binary = repo / "target/debug/scribe"


def run(*args, expected=0):
    result = subprocess.run([binary, *args], cwd=repo, text=True, capture_output=True, timeout=180)
    assert result.returncode == expected, (args, result.stderr, result.stdout)
    if expected == 3:
        assert not result.stdout
        return result.stderr
    return json.loads(result.stdout)


def artifact(path):
    return {"path": path.name, "sha256": hashlib.sha256(path.read_bytes()).hexdigest()}


def main():
    with tempfile.TemporaryDirectory(prefix="scribe-mixed-") as tmp:
        root = Path(tmp)
        toolchain = (repo / "lean/lean-toolchain").read_text().strip()
        (root / "lean-toolchain").write_text(toolchain + "\n")
        (root / "lakefile.toml").write_text(
            'name = "cost_example"\n[[lean_lib]]\nname = "Timing"\n'
        )
        proof = root / "Timing.lean"
        proof.write_text("theorem timing : 16 * 30 = 480 := rfl\n")
        measurements = root / "measurements.json"
        measurements.write_text(json.dumps({
            "source": "synthetic", "layers": 16, "ms_per_layer": 30
        }))
        ledger = {
            "id": "latency", "quantity": "480", "unit": "ms",
            "scope": "serialized latency", "evidence": ["record"], "extrapolation": None,
        }
        claim = {
            "schema_version": 1,
            "claim_id": "timing-example",
            "source_revision": "a" * 40,
            "toolchain": toolchain,
            "parameters": {},
            "artifacts": {"proof": artifact(proof), "record": artifact(measurements)},
            "propositions": [{
                "declaration": "timing", "statement": "16 * 30 = 480",
                "artifact_id": "proof", "trust": "kernel", "axioms": [],
            }],
            "heuristics": [],
            "cost_ledger": [ledger],
        }
        package = root / "claim.json"
        manifest = {
            "schema_version": 1,
            "experiment": "latency",
            "input": artifact(measurements),
            "checks": [{
                "id": "serialized", "operation": "serialized_latency",
                "unit": "ms", "ledger_id": "latency",
            }],
            "claim_id": claim["claim_id"],
            "assumptions": ["The exchanges are serialized."],
            "limitations": ["The numbers are synthetic."],
        }
        evidence = root / "evidence.json"
        command = ["evidence", "verify", root, "--format", "json"]
        mixed = [*command, "--claim", package, "--root", root, "--lake-dir", root]

        def pin():
            package.write_text(json.dumps(claim))
            sealed = run("claim", "seal", "--package", package, "--root", root)
            manifest["claim_sha256"] = sealed["package_sha256"]
            evidence.write_text(json.dumps(manifest))

        def verify_ledger(code, outcome):
            report = run(*mixed, expected=code)
            assert report["artifact_integrity"]["outcome"] == "accept"
            formal = report["formal"]
            assert formal["subject"]["package_sha256"] == manifest["claim_sha256"]
            assert formal["subject"]["cost_ledger"] == [ledger]
            assert formal["checks"][0]["statement"] == "16 * 30 = 480"
            assert formal["checks"][0]["outcome"] == "accept"
            assert formal["run"]["kernel_replay"]["probe_replayed"] is True
            check, = report["checks"]
            assert check["outcome"] == outcome and check["method"] == "derivation", check
            return check

        pin()
        partial = run(*command, expected=1)
        assert partial["formal"] is None
        assert partial["checks"][0]["outcome"] == "undetermined"
        print("PASS required companion unavailable", flush=True)

        correct = verify_ledger(0, "accept")
        assert correct["actual"] == correct["target"] == 480
        print("PASS theorem replay and 480 ms cost", flush=True)

        ledger["quantity"] = "481"
        package.write_text(json.dumps(claim))
        # Same ID, theorem and artifacts. The manifest still pins the old cost.
        stale = run(*mixed, expected=3)
        assert "mismatch" in stale, stale
        print("PASS stale companion digest rejected", flush=True)

        pin()
        incorrect = verify_ledger(2, "reject")
        assert incorrect["target"] == 481 and incorrect["actual"] == 480
        print("PASS theorem replay with rejected 481 ms cost", flush=True)

        # A true equality accompanied by the wrong input is insufficient.
        ledger["quantity"] = "480"
        other = root / "other.json"
        other.write_text(json.dumps({"source": "synthetic", "layers": 8, "ms_per_layer": 60}))
        claim["artifacts"]["record"] = artifact(other)
        pin()
        mismatch = verify_ledger(2, "reject")
        assert mismatch["actual"] is None and "binding" in mismatch["reason"], mismatch
        print("PASS ledger bound to a different measurement rejected", flush=True)


if __name__ == "__main__":
    main()
