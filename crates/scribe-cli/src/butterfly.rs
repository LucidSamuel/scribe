//! Human-facing surface for the bounded, checked Butterfly experiment.
use clap::{Args, Subcommand, ValueEnum};
use std::{fs, io::Read, path::PathBuf, time::Duration};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum ButterflyDomain {
    /// Original finite resource-trading model.
    Trading,
    /// Solana SPL / Anchor vault model (saturating_sub, account aliasing, authority, Token-2022 fee).
    #[value(name = "solana-vault")]
    SolanaVault,
    /// Ethereum ERC-4626 tokenized vault model (rounding up, solvency guard, reentrancy).
    #[value(name = "evm-erc4626")]
    EvmErc4626,
}

#[derive(Args)]
pub struct ButterflyArgs {
    #[command(subcommand)]
    command: ButterflyCommand,
}

#[derive(Subcommand)]
enum ButterflyCommand {
    /// Search a bundled protocol model and display candidate traces with verdicts.
    Demo(RunArgs),
    /// Evaluate all bundled harmful, harmless, and unreachable variants.
    Evaluate(RunArgs),
    /// Recheck a typed candidate JSON file; accepts no arbitrary Lean proof text.
    Verify {
        #[arg(long)]
        candidate: PathBuf,
        #[arg(long)]
        output: PathBuf,
        /// Protocol domain model for candidate verification.
        #[arg(long, value_enum, default_value_t = ButterflyDomain::Trading)]
        domain: ButterflyDomain,
        /// Lake project directory (default: $LAKE_DIR, then lean).
        #[arg(long)]
        lake_dir: Option<PathBuf>,
        #[arg(long, default_value_t = 120)]
        check_seconds: u64,
    },
}

#[derive(Args)]
struct RunArgs {
    /// New directory for the report and Lean verification evidence.
    #[arg(long)]
    output: PathBuf,
    /// Protocol domain model to evaluate.
    #[arg(long, value_enum, default_value_t = ButterflyDomain::Trading)]
    domain: ButterflyDomain,
    /// Trusted Lake project containing the model (default: $LAKE_DIR, then lean).
    #[arg(long)]
    lake_dir: Option<PathBuf>,
    #[arg(long, default_value_t = 6)]
    max_depth: usize,
    #[arg(long, default_value_t = 20000)]
    max_nodes: usize,
    #[arg(long, default_value_t = 500000)]
    max_edges: usize,
    /// Wall-clock limit per variant's search.
    #[arg(long, default_value_t = 10)]
    seconds: u64,
    /// Wall-clock limit per Lean verification.
    #[arg(long, default_value_t = 120)]
    check_seconds: u64,
}

fn summary(report: &serde_json::Value, detail: bool) -> String {
    let mut text = String::from(
        "Butterfly — bounded resource-trading experiment\n\n\
        Search observations and verification verdicts are separate.\n\
        No witness within a budget is UNKNOWN, never a safety proof.\n\n",
    );
    if let Some(cases) = report["cases"].as_array() {
        for case in cases {
            let outcome = case["verdict"]["outcome"]
                .as_object()
                .and_then(|object| object.keys().next())
                .map(String::as_str)
                .unwrap_or("Undetermined");
            text.push_str(&format!(
                "{}\n  verification: {}\n  conservation verdict: {}\n  search: {}\n  cost: {}\n",
                case["variant"].as_str().unwrap_or("unknown variant"),
                case["verification_status"],
                outcome,
                case["search"]["termination"],
                case["search"]["stats"]
            ));
            if detail && !case["search"]["candidate"].is_null() {
                let variant: Option<butterfly::Mutation> =
                    serde_json::from_value(case["variant"].clone()).ok();
                text.push_str("  original: amount < balance; debit amount + 1; recipient + amount; treasury + 1\n");
                if let Some(variant) = variant {
                    text.push_str(&format!("  mutation: {}\n", variant.description()));
                }
                text.push_str("  candidate trace (consult verdict before treating as checked):\n");
                let candidate = &case["search"]["candidate"];
                text.push_str("  step | action | reserve | alice | bob | treasury | total\n");
                if let Some(states) = candidate["states"].as_array() {
                    for (index, state) in states.iter().enumerate() {
                        let action = if index == 0 {
                            "initial".to_string()
                        } else {
                            candidate["actions"][index - 1].to_string()
                        };
                        let total: u64 = ["reserve", "alice", "bob", "treasury"]
                            .iter()
                            .filter_map(|k| state[k].as_u64())
                            .sum();
                        text.push_str(&format!(
                            "  {index} | {action} | {} | {} | {} | {} | {total}\n",
                            state["reserve"], state["alice"], state["bob"], state["treasury"]
                        ));
                    }
                }
                text.push_str(&format!(
                    "  baseline first differs at action {} (zero-based).\n",
                    candidate["baseline_divergence"]
                ));
                if let Ok(candidate) =
                    serde_json::from_value::<butterfly::CandidateWitness>(candidate.clone())
                {
                    let i = candidate.baseline_divergence;
                    if let (Some(state), Some(action)) =
                        (candidate.states.get(i), candidate.actions.get(i))
                    {
                        match butterfly::step(butterfly::Mutation::Baseline, *state, *action) {
                            None => text.push_str("  baseline outcome at divergence: REJECTED (trade cannot proceed).\n"),
                            Some(next) => text.push_str(&format!("  baseline outcome at divergence: {}\n", serde_json::to_string(&next).unwrap())),
                        }
                    }
                }
            }
            text.push('\n');
        }
    }
    text.push_str(&format!(
        "Checked witnesses: {}\nSafe-control false accusations: {}\n",
        report["checked_witnesses"], report["safe_false_accusations"]
    ));
    text
}

fn generic_summary(title: &str, report: &serde_json::Value, detail: bool) -> String {
    let mut text = format!(
        "Butterfly ({title}) — bounded protocol experiment\n\n\
         Search observations and verification verdicts are separate.\n\
         No witness within a budget is UNKNOWN, never a safety proof.\n\n"
    );
    if let Some(cases) = report["cases"].as_array() {
        for case in cases {
            let outcome = case["verdict"]["outcome"]
                .as_object()
                .and_then(|object| object.keys().next())
                .map(String::as_str)
                .unwrap_or("Undetermined");
            text.push_str(&format!(
                "{}\n  verification: {}\n  verdict: {}\n  search: {}\n  cost: {}\n",
                case["variant"].as_str().unwrap_or("unknown variant"),
                case["verification_status"],
                outcome,
                case["search"]["termination"],
                case["search"]["stats"]
            ));
            if detail && !case["search"]["candidate"].is_null() {
                let candidate = &case["search"]["candidate"];
                text.push_str(&format!(
                    "  original: {}\n  mutation: {}\n",
                    case["original_rule"].as_str().unwrap_or(""),
                    case["mutant_rule"].as_str().unwrap_or("")
                ));
                text.push_str(&format!(
                    "  candidate trace ({} step(s); baseline first differs at action {}):\n",
                    candidate["actions"].as_array().map_or(0, Vec::len),
                    candidate["baseline_divergence"]
                ));
                if let Some(actions) = candidate["actions"].as_array() {
                    for (idx, action) in actions.iter().enumerate() {
                        text.push_str(&format!("    action {idx}: {action}\n"));
                    }
                }
            }
            text.push('\n');
        }
    }
    text.push_str(&format!(
        "Checked witnesses: {}\nSafe-control false accusations: {}\n",
        report["checked_witnesses"], report["safe_false_accusations"]
    ));
    text
}

fn execute(args: RunArgs, detail: bool) -> Result<(), String> {
    if args.seconds == 0 || args.check_seconds == 0 || args.max_nodes == 0 || args.max_edges == 0 {
        return Err("time, node and edge budgets must be positive".into());
    }
    // Never let stale receipts from an earlier experiment accompany a new report.
    fs::create_dir(&args.output)
        .map_err(|e| format!("create new output directory {}: {e}", args.output.display()))?;
    let lake_dir = crate::orchestrate::resolve_lake_path(args.lake_dir);
    let budget = butterfly::SearchBudget {
        max_depth: args.max_depth,
        max_nodes: args.max_nodes,
        max_edges: args.max_edges,
        max_duration: Duration::from_secs(args.seconds),
    };
    let candidates = args.output.join("candidates");
    fs::create_dir(&candidates).map_err(|e| e.to_string())?;
    let (value, html, rendered) = match args.domain {
        ButterflyDomain::Trading => {
            let checker = butterfly::LeanChecker::new(
                lake_dir,
                args.output.clone(),
                Duration::from_secs(args.check_seconds),
            );
            let report = butterfly::evaluate(&checker, budget);
            for case in &report.cases {
                if let Some(candidate) = &case.search.candidate {
                    fs::write(
                        candidates.join(format!("{}.json", case.variant.as_str())),
                        serde_json::to_vec_pretty(candidate).map_err(|e| e.to_string())?,
                    )
                    .map_err(|e| e.to_string())?;
                }
            }
            let html = crate::butterfly_report::render(&report, &args.output);
            let value = serde_json::to_value(&report).map_err(|e| e.to_string())?;
            let rendered = summary(&value, detail);
            (value, html, rendered)
        }
        ButterflyDomain::SolanaVault => {
            let checker = butterfly::solana_vault::SolanaLeanChecker::new(
                lake_dir,
                args.output.clone(),
                Duration::from_secs(args.check_seconds),
            );
            let report = butterfly::solana_vault::evaluate(&checker, budget);
            for case in &report.cases {
                if let Some(candidate) = &case.search.candidate {
                    fs::write(
                        candidates.join(format!("{}.json", case.variant.as_str())),
                        serde_json::to_vec_pretty(candidate).map_err(|e| e.to_string())?,
                    )
                    .map_err(|e| e.to_string())?;
                }
            }
            let html = crate::butterfly_report::render_solana(&report, &args.output);
            let value = serde_json::to_value(&report).map_err(|e| e.to_string())?;
            let rendered = generic_summary("solana-vault", &value, detail);
            (value, html, rendered)
        }
        ButterflyDomain::EvmErc4626 => {
            let checker = butterfly::erc4626::LeanChecker::new(
                lake_dir,
                args.output.clone(),
                Duration::from_secs(args.check_seconds),
            );
            let report = butterfly::erc4626::evaluate(&checker, budget);
            for case in &report.cases {
                if let Some(candidate) = &case.search.candidate {
                    fs::write(
                        candidates.join(format!("{}.json", case.variant.as_str())),
                        serde_json::to_vec_pretty(candidate).map_err(|e| e.to_string())?,
                    )
                    .map_err(|e| e.to_string())?;
                }
            }
            let html = crate::butterfly_report::render_erc4626(&report, &args.output);
            let value = serde_json::to_value(&report).map_err(|e| e.to_string())?;
            let rendered = generic_summary("evm-erc4626", &value, detail);
            (value, html, rendered)
        }
    };
    fs::write(args.output.join("report.html"), html).map_err(|e| e.to_string())?;
    fs::write(
        args.output.join("report.json"),
        serde_json::to_vec_pretty(&value).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    fs::write(args.output.join("summary.txt"), &rendered).map_err(|e| e.to_string())?;
    print!("{rendered}");
    println!(
        "Evidence: {}\nOpen report: {}",
        args.output.display(),
        args.output.join("report.html").display()
    );
    if value["cases"].as_array().is_some_and(|cases| {
        cases
            .iter()
            .any(|case| case["verification_status"] == "unavailable")
    }) {
        return Err("one or more verification checks were unavailable; see saved report".into());
    }
    Ok(())
}

pub fn run(args: ButterflyArgs) -> i32 {
    let result = match args.command {
        ButterflyCommand::Demo(args) => execute(args, true),
        ButterflyCommand::Evaluate(args) => execute(args, false),
        ButterflyCommand::Verify {
            candidate,
            output,
            domain,
            lake_dir,
            check_seconds,
        } => verify(
            candidate,
            output,
            domain,
            crate::orchestrate::resolve_lake_path(lake_dir),
            check_seconds,
        ),
    };
    match result {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("Butterfly: {error}");
            3
        }
    }
}

fn verify_result_status(
    result: butterfly::CheckResult,
) -> Result<(&'static str, serde_json::Value), String> {
    Ok(match result {
        butterfly::CheckResult::Verified(evidence) => (
            "checked",
            serde_json::to_value(evidence).map_err(|e| e.to_string())?,
        ),
        butterfly::CheckResult::Invalid(error) => ("rejected", serde_json::json!({"error": error})),
        butterfly::CheckResult::Unavailable(error) => {
            ("unavailable", serde_json::json!({"error": error}))
        }
    })
}

fn verify(
    candidate: PathBuf,
    output: PathBuf,
    domain: ButterflyDomain,
    lake_dir: PathBuf,
    seconds: u64,
) -> Result<(), String> {
    if seconds == 0 {
        return Err("verification time budget must be positive".into());
    }
    let mut bytes = Vec::new();
    fs::File::open(candidate)
        .map_err(|e| e.to_string())?
        .take(1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > 1024 * 1024 {
        return Err("candidate exceeds 1 MiB limit".into());
    }
    let (status, details, candidate_json) = match domain {
        ButterflyDomain::Trading => {
            use butterfly::WitnessChecker;
            let candidate: butterfly::CandidateWitness =
                serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
            fs::create_dir(&output).map_err(|e| format!("create new output directory: {e}"))?;
            let checker =
                butterfly::LeanChecker::new(lake_dir, output.clone(), Duration::from_secs(seconds));
            let (status, details) = verify_result_status(checker.check(&candidate))?;
            (
                status,
                details,
                serde_json::to_value(&candidate).map_err(|e| e.to_string())?,
            )
        }
        ButterflyDomain::SolanaVault => {
            use butterfly::solana_vault::SolanaWitnessChecker;
            let candidate: butterfly::solana_vault::CandidateWitness =
                serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
            fs::create_dir(&output).map_err(|e| format!("create new output directory: {e}"))?;
            let checker = butterfly::solana_vault::SolanaLeanChecker::new(
                lake_dir,
                output.clone(),
                Duration::from_secs(seconds),
            );
            let (status, details) = verify_result_status(checker.check(&candidate))?;
            (
                status,
                details,
                serde_json::to_value(&candidate).map_err(|e| e.to_string())?,
            )
        }
        ButterflyDomain::EvmErc4626 => {
            use butterfly::erc4626::WitnessChecker;
            let candidate: butterfly::erc4626::CandidateWitness =
                serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
            fs::create_dir(&output).map_err(|e| format!("create new output directory: {e}"))?;
            let checker = butterfly::erc4626::LeanChecker::new(
                lake_dir,
                output.clone(),
                Duration::from_secs(seconds),
            );
            let (status, details) = verify_result_status(checker.check(&candidate))?;
            (
                status,
                details,
                serde_json::to_value(&candidate).map_err(|e| e.to_string())?,
            )
        }
    };
    let report = serde_json::json!({"schema_version": 1, "verification_status": status, "candidate": candidate_json, "details": details});
    fs::write(
        output.join("report.json"),
        serde_json::to_vec_pretty(&report).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    println!("Verification: {status}\nEvidence: {}", output.display());
    if status != "checked" {
        return Err(format!("candidate verification {status}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unchecked_candidates_are_not_rendered_as_checked() {
        let report = serde_json::json!({"cases": [{"variant": "duplicate_credit", "verdict": "unknown", "search": {"termination": "witness_found", "stats": {}, "candidate": {"actions": []}}}], "checked_witnesses": 0, "safe_false_accusations": 0});
        let text = summary(&report, true);
        assert!(text.contains("consult verdict"));
        assert!(text.contains("Checked witnesses: 0"));
        assert!(text.contains("never a safety proof"));
    }
}
