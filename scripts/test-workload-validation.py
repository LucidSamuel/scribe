#!/usr/bin/env python3
"""Exercise `scribe workload calibrate`, `scribe workload triage`, and the GPU bench dry-run.

Run after `cargo build -p scribe-cli`.
"""
import json
from pathlib import Path
import subprocess
import tempfile

root = Path(__file__).resolve().parents[1]
binary = str(root / "target/debug/scribe")


def run(cmd, *, expect=0):
    completed = subprocess.run(
        cmd, cwd=root, capture_output=True, text=True, timeout=300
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
        run([binary, "workload", "calibrate", "--output", str(cal_dir)])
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
        print(
            f"PASS workload calibrate (naive escaped {len(naive['escaped'])}/16, calibrated caught 16/16)",
            flush=True,
        )

        triage_dir = base / "triage"
        run([
            binary, "workload", "triage",
            "--mutant", "flash-attn-missing-tail-mask",
            "--output", str(triage_dir),
        ])
        dossier = json.loads((triage_dir / "dossier.json").read_text())
        assert dossier["final_status"] == "resolved", dossier
        assert dossier["minimal_repro"]["shape"]["seq_len"] < dossier["initial_case"]["shape"]["seq_len"]
        assert len(dossier["attempts"]) == 3
        triage_html = (triage_dir / "report.html").read_text()
        assert "REWARD-HACK" in triage_html
        assert "RESOLVED (VERIFIED FIX)" in triage_html
        print("PASS workload triage (delta-debug shrink + reward-hack rejection + resolved)", flush=True)

        nan_triage_dir = base / "triage-nan"
        run([
            binary, "workload", "triage",
            "--mutant", "fp8-gemm-zero-block-nan",
            "--output", str(nan_triage_dir),
        ])
        nan_dossier = json.loads((nan_triage_dir / "dossier.json").read_text())
        assert nan_dossier["final_status"] == "resolved", nan_dossier
        init_diff = nan_dossier["shrink_trace"]["initial_diff"]
        assert init_diff["max_abs_err"] == "Infinity", init_diff
        assert init_diff["worst_got"] == "NaN", init_diff
        print("PASS workload triage non-finite JSON serialization (fp8-gemm-zero-block-nan)", flush=True)

        dry_out = base / "gpu-dry-run.json"
        run([
            "python3", "examples/ml-workloads/triton_workload_bench.py",
            "--mode", "dry-run", "--output", str(dry_out),
        ])
        assert dry_out.is_file()
        print("PASS triton_workload_bench.py --mode dry-run", flush=True)


if __name__ == "__main__":
    main()
