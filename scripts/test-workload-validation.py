#!/usr/bin/env python3
"""Exercise `scribe workload calibrate`, `scribe workload triage`, and the GPU bench dry-run.

Run after `cargo build -p scribe-cli`.
"""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

root = Path(__file__).resolve().parents[1]
binary = str(root / "target/debug/scribe")


def run(cmd, *, expect=0, env=None):
    completed = subprocess.run(
        cmd, cwd=root, env=env, capture_output=True, text=True, timeout=300
    )
    assert completed.returncode == expect, (
        cmd,
        completed.returncode,
        completed.stdout[-2000:],
        completed.stderr[-2000:],
    )
    return completed


def main():
    with tempfile.TemporaryDirectory(prefix="scribe-workload-") as tmp:
        base = Path(tmp)

        cal_dir = base / "calibrate"
        calibration = run([binary, "workload", "calibrate", "--output", str(cal_dir)])
        report = json.loads((cal_dir / "report.json").read_text())
        naive = report["numerical"]["naive_discrimination"]
        cal = report["numerical"]["calibrated_discrimination"]
        assert len(naive["escaped"]) >= 6, naive
        assert cal["negatives_caught"] == 16 and cal["negatives_total"] == 16, cal
        assert cal["positives_accepted"] == 4 and cal["escaped"] == [], cal
        assert report["scheduler_efficiency"]["compute_saved_pct"] > 0.0
        assert "Undetermined" in report["perf_noisy_jitter_outcome"]
        html = (cal_dir / "report.html").read_text()
        assert "NAIVE CI ESCAPE ALARM" in html
        assert "simulation" in report["scope"]
        assert "Modeled savings" in report["scheduler_basis"]
        for rendered in (calibration.stdout, html):
            assert report["scope"] in rendered
            assert report["scheduler_basis"] in rendered
        print(
            f"PASS workload calibrate (naive escaped {len(naive['escaped'])}/16, calibrated caught 16/16)",
            flush=True,
        )

        harmful = [entry["mutant_id"] for entry in report["numerical"]["entries"]
                   if entry["expected_harmful"]]
        assert len(set(harmful)) == 16
        for mutant in harmful:
            triage_dir = base / mutant
            result = run([
                binary, "workload", "triage", "--mutant", mutant,
                "--output", str(triage_dir),
            ])
            dossier = json.loads((triage_dir / "dossier.json").read_text())
            assert dossier["final_status"] == "resolved", mutant
            assert len(dossier["attempts"]) == 3, mutant
            assert "predefined" in dossier["scope"] and "simulation" in dossier["scope"]
            triage_html = (triage_dir / "report.html").read_text()
            assert dossier["scope"] in result.stdout and dossier["scope"] in triage_html
            assert "REWARD-HACK" in triage_html
            assert "RESOLVED (FIXTURE)" in triage_html
            if mutant == "flash-attn-missing-tail-mask":
                assert dossier["minimal_repro"]["shape"]["seq_len"] < dossier["initial_case"]["shape"]["seq_len"]
            if mutant == "fp8-gemm-zero-block-nan":
                init_diff = dossier["shrink_trace"]["initial_diff"]
                assert init_diff["max_abs_err"] == "Infinity", init_diff
                assert init_diff["worst_got"] == "NaN", init_diff
        print("PASS workload triage (16 fixtures, shrink, patch checks, non-finite JSON)", flush=True)

        # A broken binary installation can raise OSError even when torch is present.
        # Leave a marker so an eager import cannot pass by swallowing the error.
        marker = base / "imported"
        for module in ("torch", "triton"):
            (base / f"{module}.py").write_text(
                f"from pathlib import Path\nPath({str(marker)!r}).touch()\n"
                "raise OSError('incompatible architecture')\n"
            )
        env = dict(os.environ, PYTHONPATH=str(base))
        dry_out = base / "gpu-dry-run.json"
        bench = [sys.executable, "examples/ml-workloads/triton_workload_bench.py"]
        run([*bench, "--mode", "dry-run", "--output", str(dry_out)], env=env)
        assert not marker.exists()
        plan = json.loads(dry_out.read_text())
        assert plan["mode"] == "dry-run" and plan["hardware"]["backend"] == "dry-run"
        assert len(plan["kernels"]) == 4
        for mode in ("cpu", "gpu"):
            failed = run([*bench, "--mode", mode], expect=3, env=env)
            assert marker.is_file() and "incompatible architecture" in failed.stderr
            assert "Cannot load PyTorch" in failed.stderr
        print("PASS GPU plan without optional imports and execution diagnostics", flush=True)


if __name__ == "__main__":
    main()
