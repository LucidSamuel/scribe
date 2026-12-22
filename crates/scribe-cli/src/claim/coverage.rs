//! Coverage is a projection of a successful, local verification. Never assign
//! credit based on a supplied receipt, a declared trust mode or an artifact name.
use super::{read_package, sha256_hex, verify};
use scribe_claim::ClaimPackage;
use scribe_core::{Evidence, Outcome};
use serde_json::{json, Value};
use std::{fs::OpenOptions, io::Write, path::Path};

const ASSUMPTIONS: &[&str] = &[
    "The project sources, claim statements and local runner are trusted.",
    "The Lean toolchain and compiled external dependencies are trusted.",
    "The checkout stays immutable throughout verification.",
    "Each theorem is conditional on the hypotheses in its exact statement and the listed axioms.",
];

const GAPS: &[(&str, &str)] = &[
    (
        "intended specification",
        "A reviewer must check that the formal statements express the intended property.",
    ),
    (
        "implementation correspondence",
        "Replay alone establishes no link to the behavior of deployed source code.",
    ),
    (
        "serialization",
        "No correspondence to a deployed encoder or decoder was checked.",
    ),
    (
        "compiled executable",
        "No source-to-binary relationship was checked.",
    ),
    (
        "hardware execution",
        "No physical execution record was checked.",
    ),
    (
        "revision provenance",
        "The source revision is a package declaration. File hashes alone do not authenticate it.",
    ),
    (
        "parameter interpretation",
        "Package parameters are declared metadata. Review their relationship to the exact statements.",
    ),
];

fn checked(method: &str, summary: &str) -> Value {
    crate::verdict::report_check(
        method,
        Outcome::Accept(Evidence {
            summary: summary.into(),
            details: vec![],
        }),
    )
}

pub(super) fn check(
    package: &Path,
    root: &Path,
    lake_dir: &Path,
    lean_src_dir: Option<&Path>,
    receipt_out: Option<&Path>,
    companion: Option<(&str, &str)>,
) -> Result<(ClaimPackage, Value), String> {
    let package = read_package(package)?;
    let receipt = verify(&package, root, lake_dir, lean_src_dir, companion)?;
    let verification = &receipt["verification"];
    // Same serialization as 'claim verify' for THIS run. A second call builds
    // a fresh probe and has its own receipt even if the package is identical.
    let mut bytes = serde_json::to_vec_pretty(&receipt).map_err(|e| e.to_string())?;
    bytes.push(b'\n');
    if let Some(path) = receipt_out {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options
            .open(path)
            .and_then(|mut file| file.write_all(&bytes))
            .map_err(|e| format!("cannot create receipt {}: {e}", path.display()))?;
    }

    let checks: Vec<_> = package
        .propositions
        .iter()
        .enumerate()
        .map(|(index, p)| {
            let mut row = checked(
                "kernel_replay",
                "The statement matches the replayed theorem and exact allowed axiom set.",
            );
            row["scope"] = json!("declared Lean theorem");
            row["declaration"] = json!(p.declaration);
            row["statement"] = json!(p.statement);
            row["declared_trust"] = json!(p.trust);
            row["axioms"] = json!(p.axioms);
            row["artifact_id"] = json!(p.artifact_id);
            row["artifact_sha256"] = json!(package.artifacts[&p.artifact_id].sha256);
            row["evidence_pointer"] =
                json!(format!("/sealed_package/package/propositions/{index}"));
            row
        })
        .collect();
    let mut gaps: Vec<_> = GAPS
        .iter()
        .map(|(scope, reason)| {
            json!({
                "scope": scope, "coverage": "unverified", "reason": reason
            })
        })
        .collect();
    for (scope, present) in [
        ("cost ledger", !package.cost_ledger.is_empty()),
        ("heuristics", !package.heuristics.is_empty()),
    ] {
        if present {
            gaps.push(json!({
                "scope": scope,
                "coverage": "out_of_scope",
                "reason": "Package integrity covers the declaration. Its accuracy needs a separate check."
            }));
        }
    }

    let report = json!({
        "schema": "scribe-claim-coverage-v1",
        "checker": {"name": env!("CARGO_PKG_NAME"), "version": env!("CARGO_PKG_VERSION"), "kind": verification["kind"]},
        "subject": {
            "claim_id": package.claim_id,
            "package_sha256": receipt["sealed_package"]["package_sha256"],
            "declared_revision": package.source_revision,
            "revision_provenance": "unverified",
            "parameters": package.parameters,
            "artifacts": package.artifacts,
            "cost_ledger": package.cost_ledger,
            "heuristics": package.heuristics
        },
        "run": {
            "receipt_sha256": sha256_hex(&bytes),
            "receipt_scope": "formal_claim_only",
            "environment_sha256": verification["environment_sha256"],
            "toolchain": verification["toolchain"],
            "kernel_replay": verification["kernel_replay"],
        },
        "artifact_integrity": checked("sha256", "All declared artifact digests matched."),
        "checks": checks,
        "assumptions": ASSUMPTIONS,
        "gaps": gaps,
    });
    Ok((package, report))
}

pub(crate) fn print_text(report: &Value) {
    let subject = &report["subject"];
    let checks = report["checks"].as_array().expect("coverage checks");
    println!("Scribe verification coverage — {}", subject["claim_id"]);
    println!("Package SHA-256  {}", subject["package_sha256"]);
    println!(
        "Receipt SHA-256 (formal claim only)  {}",
        report["run"]["receipt_sha256"]
    );
    println!("Declared metadata     {}", subject["parameters"]);
    println!(
        "Artifact integrity    {}",
        report["artifact_integrity"]["summary"].as_str().unwrap()
    );
    println!(
        "Formal declarations   {}/{} ACCEPT (oracle unmeasured)",
        checks
            .iter()
            .filter(|check| check["outcome"] == "accept")
            .count(),
        checks.len(),
    );
    println!("Checked statement binding, kernel replay and exact axiom dependencies.");
    for check in checks {
        println!(
            "\n  {}  {}",
            check["declaration"],
            check["summary"].as_str().unwrap()
        );
        println!("  {}", check["statement"]);
        println!(
            "  Declared trust  {}    Verification performed  {}",
            check["declared_trust"].as_str().unwrap(),
            check["method"].as_str().unwrap()
        );
        println!("  Axioms  {}", check["axioms"]);
        println!("  Artifact SHA-256  {}", check["artifact_sha256"]);
    }
    println!("\nAssumptions");
    for assumption in ASSUMPTIONS {
        println!("  {assumption}");
    }
    println!("\nCoverage gaps");
    for gap in report["gaps"].as_array().expect("coverage gaps") {
        println!(
            "  {:<13} {} — {}",
            gap["coverage"].as_str().unwrap().to_ascii_uppercase(),
            gap["scope"].as_str().unwrap(),
            gap["reason"].as_str().unwrap()
        );
    }
}
