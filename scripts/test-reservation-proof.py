#!/usr/bin/env python3
"""Require the permanent retirement proof to detect a change in recovery."""
from pathlib import Path
import subprocess
import tempfile

lean = Path(__file__).resolve().parents[1] / "lean"
source = (lean / "ZkGadgets/Butterfly/Reservation.lean").read_text()
rule = "| .baseline, .reserved _ => .retired"
assert source.count(rule) == 1
assert "#audit_axioms restart_burns_reservation" in source
with tempfile.TemporaryDirectory() as tmp:
    path = Path(tmp) / "Recovery.lean"
    for mutant in (False, True):
        path.write_text(source.replace(rule, rule.replace(".retired", ".fresh")) if mutant else source)
        result = subprocess.run(["lake", "env", "lean", path], cwd=lean, text=True,
                                stderr=subprocess.STDOUT, stdout=subprocess.PIPE, timeout=300)
        if mutant:
            assert result.returncode != 0 and "restart_burns_reservation" in result.stdout, result.stdout
            assert "retired_stays" in result.stdout, result.stdout
        else:
            assert result.returncode == 0, result.stdout
print("PASS baseline compiles and reopening a reserved slot fails the permanent retirement proof")
