#!/usr/bin/env python3
"""Exercise Solana Vault and Ethereum ERC-4626 Butterfly domains and Foundry calibration.

Run after `cargo build -p scribe-cli`.
"""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

root = Path(__file__).resolve().parents[1]
binary = str(root / "target/debug/scribe")
lake = str(root / "lean")


def run(cmd, *, expect=0, env=None):
    completed = subprocess.run(
        cmd, cwd=root, env=env, capture_output=True, text=True, timeout=600
    )
    assert completed.returncode == expect, (
        cmd,
        completed.returncode,
        completed.stdout[-2000:],
        completed.stderr[-2000:],
    )
    return completed


def main():
    with tempfile.TemporaryDirectory(prefix="scribe-cross-eco-") as tmp:
        base = Path(tmp)
        env = dict(os.environ, LAKE_DIR=lake)

        # 1. Solana Vault domain: 4 harmful checked refutations, 3 checked safe controls.
        sol_out = base / "solana"
        run([binary, "butterfly", "demo", "--domain", "solana-vault", "--output", str(sol_out)], env=env)
        sol_report = json.loads((sol_out / "report.json").read_text())
        assert sol_report["checked_witnesses"] == 4, sol_report
        assert sol_report["safe_false_accusations"] == 0, sol_report
        assert (sol_out / "report.html").is_file()
        assert "Solana Vault" in (sol_out / "report.html").read_text()
        sol_verify = base / "solana-verify"
        run([
            binary, "butterfly", "verify", "--domain", "solana-vault",
            "--candidate", str(sol_out / "candidates/duplicate_account_alias.json"),
            "--output", str(sol_verify),
        ], env=env)
        print("PASS solana-vault butterfly + candidate recheck", flush=True)

        # 2. Ethereum ERC-4626 domain: 4 harmful checked refutations, 3 checked safe controls.
        evm_out = base / "evm"
        run([binary, "butterfly", "demo", "--domain", "evm-erc4626", "--output", str(evm_out)], env=env)
        evm_report = json.loads((evm_out / "report.json").read_text())
        assert evm_report["checked_witnesses"] == 4, evm_report
        assert evm_report["safe_false_accusations"] == 0, evm_report
        assert (evm_out / "report.html").is_file()
        assert "ERC-4626 Vault" in (evm_out / "report.html").read_text()
        evm_verify = base / "evm-verify"
        run([
            binary, "butterfly", "verify", "--domain", "evm-erc4626",
            "--candidate", str(evm_out / "candidates/rounding_up_redeem.json"),
            "--output", str(evm_verify),
        ], env=env)
        print("PASS evm-erc4626 butterfly + candidate recheck", flush=True)

        # 3. Rust Cargo oracle calibration (runs live offline on examples/cargo-ots).
        c_out = base / "cargo"
        run([
            binary, "cargo", "calibrate",
            "--project", "examples/cargo-ots",
            "--manifest", "examples/cargo-ots/mutants.json",
            "--offline",
            "--output", str(c_out),
        ], expect=2, env=env)
        c_report = json.loads((c_out / "report.json").read_text())
        c_disc = c_report["discrimination"]
        assert c_disc["negatives_caught"] == 3, c_disc
        assert c_disc["negatives_total"] == 4, c_disc
        assert c_disc["positives_accepted"] == 2, c_disc
        assert c_disc["escaped"] == ["harmful-drop-pk-seed-binding"], c_disc
        assert "ESCAPE ALARM" in (c_out / "report.html").read_text()
        print("PASS cargo calibrate live escape-alarm verification", flush=True)

        # 4. Foundry oracle calibration (runs live when `forge` is installed).
        forge_bin = shutil.which("forge")
        if not forge_bin:
            home_forge = Path.home() / ".foundry/bin/forge"
            if home_forge.is_file():
                forge_bin = str(home_forge)
        if forge_bin:
            f_out = base / "foundry"
            run([
                binary, "foundry", "calibrate",
                "--project", "examples/foundry-erc4626",
                "--manifest", "examples/foundry-erc4626/mutants.json",
                "--forge-bin", forge_bin,
                "--output", str(f_out),
            ], expect=2, env=env)
            f_report = json.loads((f_out / "report.json").read_text())
            disc = f_report["discrimination"]
            assert disc["negatives_caught"] == 3, disc
            assert disc["negatives_total"] == 4, disc
            assert disc["positives_accepted"] == 2, disc
            assert disc["escaped"] == ["harmful-ceil-rounding-redeem"], disc
            assert "ESCAPE ALARM" in (f_out / "report.html").read_text()
            print("PASS foundry calibrate live escape-alarm verification", flush=True)
        else:
            print("SKIP foundry calibrate live check (forge not installed)", flush=True)


if __name__ == "__main__":
    main()
