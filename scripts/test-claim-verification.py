#!/usr/bin/env python3
"""Exercise the real CLI and Lean kernel. Run after cargo build -p scribe-cli."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

repo = Path(__file__).resolve().parents[1]
lake = repo / "lean"
bench = lake / "ZkGadgets/Bench"
bench.mkdir(parents=True, exist_ok=True)
binary = repo / "target/debug/scribe"

with tempfile.TemporaryDirectory(prefix="ClaimRegression", dir=bench) as temporary:
    directory = Path(temporary)
    proof = directory / "Proof.lean"
    proof.write_text(
        "theorem claim_good : 1 + 1 = 2 := rfl\n"
        "theorem claim_bad : False := by sorry\n"
        "theorem claim_transitive : False := claim_bad\n"
    )
    package = {
        "schema_version": 1,
        "claim_id": "regression",
        "source_revision": subprocess.check_output(
            ["git", "rev-parse", "HEAD"], cwd=repo, text=True
        ).strip(),
        "toolchain": (lake / "lean-toolchain").read_text().strip(),
        "parameters": {},
        "artifacts": {
            "proof": {
                "path": str(proof.relative_to(repo)),
                "sha256": hashlib.sha256(proof.read_bytes()).hexdigest(),
            }
        },
        "propositions": [{
            "declaration": "claim_good",
            "statement": "1 + 1 = 2",
            "artifact_id": "proof",
            "trust": "kernel",
            "axioms": [],
        }],
        "heuristics": [],
        "cost_ledger": [],
    }

    def check(label, mutate, expected_error=None, *, lake_dir=lake, env=None, cwd=repo):
        candidate = json.loads(json.dumps(package))
        mutate(candidate)
        path = directory / "package.json"
        path.write_text(json.dumps(candidate))
        command = [str(binary), "claim", "verify", "--package", str(path), "--root", str(repo)]
        if lake_dir is not None:
            command += ["--lake-dir", str(lake_dir)]
        result = subprocess.run(command, cwd=cwd, env=env, text=True,
                                capture_output=True, timeout=120)
        if expected_error is None:
            assert result.returncode == 0, result.stderr
            receipt = json.loads(result.stdout)
            assert receipt["verification"]["declarations"] == ["claim_good"]
            assert receipt["verification"]["kind"] == "lean_statement_and_axiom_check_v1"
        else:
            assert result.returncode == 3, (label, result.stdout, result.stderr)
            assert not result.stdout, (label, result.stdout)
            assert expected_error in result.stderr, (label, result.stderr)
        print(f"PASS {label}", flush=True)

    decoy = directory / "Decoy.lean"
    proof_module = ".".join(proof.relative_to(lake).with_suffix("").parts)
    decoy.write_text(f"import {proof_module}\n")

    def wrong_artifact(candidate):
        candidate["artifacts"]["decoy"] = {
            "path": str(decoy.relative_to(repo)),
            "sha256": hashlib.sha256(decoy.read_bytes()).hexdigest(),
        }
        candidate["propositions"][0]["artifact_id"] = "decoy"

    check("valid theorem binding via LAKE_DIR from another directory", lambda p: None,
          cwd=directory, lake_dir=None, env=dict(os.environ, LAKE_DIR=str(lake)))
    check("explicit --lake-dir overrides LAKE_DIR", lambda p: None,
          cwd=directory, env=dict(os.environ, LAKE_DIR=str(directory / "missing")))

    # Model a checker that reports success but exits before compiling the probe.
    # The actual Lake build still runs for the trusted proof and audit modules.
    shim = directory / "bin"
    shim.mkdir()
    lake_shim = shim / "lake"
    lake_shim.write_text('#!/bin/sh\nif [ "$1" = env ]; then exit 0; fi\n'
                         'exec "$SCRIBE_TEST_REAL_LAKE" "$@"\n')
    lake_shim.chmod(0o755)
    real_lake = shutil.which("lake")
    assert real_lake, "Lake must be available to run this suite"
    check("successful exit without compiled probe", lambda p: None,
          "did not produce a compiled verification artifact",
          env=dict(os.environ, PATH=str(shim) + os.pathsep + os.environ["PATH"],
                   SCRIBE_TEST_REAL_LAKE=real_lake))
    check("declaration in another module", wrong_artifact,
          "claim declaration is not defined in its artifact module")
    check("wrong statement", lambda p: p["propositions"][0].update(statement="False"),
          "does not match theorem type")
    check("missing declaration", lambda p: p["propositions"][0].update(declaration="missing_claim"),
          "Unknown constant")
    check("axiom declaration mismatch",
          lambda p: p["propositions"][0].update(axioms=["Classical.choice"]),
          "declared axioms do not match")
    check("transitive sorry",
          lambda p: p["propositions"][0].update(declaration="claim_transitive", statement="False"),
          "untrusted axioms")
    check("statement command injection",
          lambda p: p["propositions"][0].update(statement="True\ntheorem injected : True := by trivial"),
          "invalid claim statement")
    check("custom tactics in nested statement terms",
          lambda p: p["propositions"][0].update(statement="1 + 1 = (by exact 2 : Nat)"),
          "only support plain by decide")
    check("changed proof hash",
          lambda p: p["artifacts"]["proof"].update(sha256="0" * 64),
          "SHA-256 mismatch")
    check("native trust rejected",
          lambda p: p["propositions"][0].update(trust="native_decide"),
          "native_decide claims are not supported")
    check("toolchain mismatch",
          lambda p: p.update(toolchain="another-toolchain"),
          "package toolchain must equal")
