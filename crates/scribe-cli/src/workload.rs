//! CLI surface for ML training workload validation and agentic triage (`scribe workload`).
use clap::{Args, Subcommand};
use oracle_workload::{
    mutants::WorkloadMutant,
    run_full_calibration, run_triage_demonstration,
    triage::{PatchVerdict, TriageDossier, TriageStatus},
    FullWorkloadCalibrationReport,
};
use scribe_core::Outcome;
use std::{fs, path::PathBuf};

#[derive(Args)]
pub(crate) struct WorkloadArgs {
    #[command(subcommand)]
    command: WorkloadCommand,
}

#[derive(Subcommand)]
enum WorkloadCommand {
    /// Run Naive `randn`+`allclose` vs. Calibrated adversarial numerical calibration,
    /// tiered scheduler efficiency comparison, and statistical perf oracle calibration.
    Calibrate {
        /// Optional new output directory for `report.json`, `summary.txt`, and `report.html`.
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// Run the delta-debugging minimal-repro shrinker and anti-reward-hacking
    /// fix-verification triage loop on a failing ML kernel defect.
    Triage {
        /// Mutant id from `workload-numerical-v1` (default: `flash-attn-missing-tail-mask`).
        #[arg(long, default_value = "flash-attn-missing-tail-mask")]
        mutant: String,
        /// Optional new output directory for `dossier.json`, `summary.txt`, and `report.html`.
        #[arg(long)]
        output: Option<PathBuf>,
    },
}

fn render_calibration_summary(report: &FullWorkloadCalibrationReport) -> String {
    let naive = &report.numerical.naive_discrimination;
    let cal = &report.numerical.calibrated_discrimination;
    let sched = &report.scheduler_efficiency;
    let perf = &report.perf_discrimination;
    let mut out = format!(
        "Scribe ML Workload Validation — corpus {}\n\n\
         1. Numerical Oracle Calibration (4 kernels x 20 mutants: 16 harmful, 4 safe)\n\
            Naive (randn + allclose 1e-2): {}/{} caught, {}/{} safe accepted — ESCAPED: {}\n\
            Calibrated (7 adversarial regimes + fp64 ref): {}/{} caught, {}/{} safe accepted — ESCAPED: {}\n\n\
         2. Tiered Validation Scheduler Efficiency (brute-force vs. cached+prioritized+early-stop)\n\
            Compute saved: {} ms ({:.1}%)\n\
            Signal efficiency gain: {:.2}x ({:.2} vs {:.2} checks/compute-sec)\n\n\
         3. Statistical Performance Regression Oracle (Mann-Whitney U + Bootstrap 95% CI)\n\
            Calibration: {}/{} regressions caught, {}/{} safe accepted, {} escapes\n\
            Noisy-jitter control: {}\n",
        report.numerical.corpus_version,
        naive.negatives_caught,
        naive.negatives_total,
        naive.positives_accepted,
        naive.positives_total,
        naive.escaped.len(),
        cal.negatives_caught,
        cal.negatives_total,
        cal.positives_accepted,
        cal.positives_total,
        cal.escaped.len(),
        sched.compute_saved_ms,
        sched.compute_saved_pct,
        sched.signal_efficiency_gain,
        sched.signal_per_compute_sec,
        sched.brute_force_signal_per_compute_sec,
        perf.negatives_caught,
        perf.negatives_total,
        perf.positives_accepted,
        perf.positives_total,
        perf.escaped.len(),
        report.perf_noisy_jitter_outcome.tag(),
    );
    if !naive.escaped.is_empty() {
        out.push_str("\nHarmful ML defects that silently ESCAPED naive `randn` + `allclose`:\n");
        for entry in report.numerical.entries.iter().filter(|e| e.escaped_naive) {
            let regime = entry
                .calibrated_trigger_regime
                .map(|r| r.as_str())
                .unwrap_or("unknown");
            out.push_str(&format!(
                "  [ESCAPE_ALARM -> CAUGHT] {} ({}, bug={}) — caught by regime `{}` (max_abs={:.3e}, non_finite={})\n",
                entry.mutant_id,
                entry.kernel.as_str(),
                entry.bug_class.as_str(),
                regime,
                entry.calibrated_worst_diff.max_abs_err,
                entry.calibrated_worst_diff.non_finite_count
            ));
        }
    }
    out
}

fn render_triage_summary(dossier: &TriageDossier) -> String {
    let mut out = format!(
        "Scribe ML Workload Triage Dossier — {}\n\n\
         Kernel: {}\n\
         Final status: {:?}\n\
         Sealed SHA-256: {}\n\
         Initial failing shape: batch={}, seq_len={}, hidden_dim={}, block_size={}, ranks={} (regime={})\n\
         Minimal repro shape:   batch={}, seq_len={}, hidden_dim={}, block_size={}, ranks={} ({} shrink evals, {:.1}x volume reduction)\n\n\
         Patch Verification Gate (anti-reward-hacking + corpus discrimination + perf parity):\n",
        dossier.incident_id,
        dossier.kernel.as_str(),
        dossier.final_status,
        dossier.sealed_sha256,
        dossier.initial_case.shape.batch,
        dossier.initial_case.shape.seq_len,
        dossier.initial_case.shape.hidden_dim,
        dossier.initial_case.shape.block_size,
        dossier.initial_case.shape.ranks,
        dossier.initial_case.regime.as_str(),
        dossier.minimal_repro.shape.batch,
        dossier.minimal_repro.shape.seq_len,
        dossier.minimal_repro.shape.hidden_dim,
        dossier.minimal_repro.shape.block_size,
        dossier.minimal_repro.shape.ranks,
        dossier.shrink_trace.evaluations_spent,
        dossier.shrink_trace.volume_reduction_ratio(),
    );
    for eval in &dossier.attempts {
        let (tag, detail) = match &eval.verdict {
            PatchVerdict::Accept { summary } => ("ACCEPTED", summary.clone()),
            PatchVerdict::Reject {
                reason,
                alarm,
                details,
            } => (
                "REJECTED",
                format!("{reason:?} [{alarm}]: {}", details.join("; ")),
            ),
            PatchVerdict::Escalate { reason, details } => {
                ("ESCALATED", format!("{reason}: {}", details.join("; ")))
            }
        };
        out.push_str(&format!(
            "  [{tag}] {} — {}\n    verdict: {detail}\n",
            eval.attempt.patch_id, eval.attempt.hypothesis
        ));
    }
    if let Some(reason) = &dossier.escalation_reason {
        out.push_str(&format!("\nEscalation reason: {reason}\n"));
    }
    out
}

pub(crate) fn run(args: WorkloadArgs) -> i32 {
    match args.command {
        WorkloadCommand::Calibrate { output } => {
            if let Some(dir) = &output {
                if let Err(e) = fs::create_dir(dir) {
                    eprintln!(
                        "Workload calibration error: create new output directory {}: {e}",
                        dir.display()
                    );
                    return 3;
                }
            }
            let report = run_full_calibration();
            let summary = render_calibration_summary(&report);
            if let Some(dir) = &output {
                let write_res = (|| -> Result<(), String> {
                    fs::write(
                        dir.join("report.json"),
                        serde_json::to_vec_pretty(&report).map_err(|e| e.to_string())?,
                    )
                    .map_err(|e| e.to_string())?;
                    fs::write(dir.join("summary.txt"), &summary).map_err(|e| e.to_string())?;
                    fs::write(
                        dir.join("report.html"),
                        crate::butterfly_report::render_workload_calibration(&report),
                    )
                    .map_err(|e| e.to_string())?;
                    Ok(())
                })();
                if let Err(e) = write_res {
                    eprintln!("Workload calibration error: write report: {e}");
                    return 3;
                }
                print!("{summary}");
                println!(
                    "\nEvidence: {}\nOpen report: {}",
                    dir.display(),
                    dir.join("report.html").display()
                );
            } else {
                print!("{summary}");
            }
            let num = &report.numerical.calibrated_discrimination;
            let perf = &report.perf_discrimination;
            if num.has_escapes() || perf.has_escapes() {
                2
            } else if matches!(report.perf_noisy_jitter_outcome, Outcome::Undetermined(_))
                && num.negatives_caught == num.negatives_total
                && num.positives_accepted == num.positives_total
                && perf.negatives_caught == perf.negatives_total
                && perf.positives_accepted == perf.positives_total
            {
                0
            } else {
                1
            }
        }
        WorkloadCommand::Triage { mutant, output } => {
            let Some(parsed) = WorkloadMutant::from_id(&mutant) else {
                eprintln!(
                    "Workload triage error: unknown mutant '{mutant}'. Valid harmful ids include: \
                     flash-attn-missing-tail-mask, rmsnorm-bf16-accum, fp8-gemm-zero-block-nan, \
                     grad-clip-missing-rank-all-reduce"
                );
                return 3;
            };
            if let Some(dir) = &output {
                if let Err(e) = fs::create_dir(dir) {
                    eprintln!(
                        "Workload triage error: create new output directory {}: {e}",
                        dir.display()
                    );
                    return 3;
                }
            }
            let dossier = match run_triage_demonstration(parsed) {
                Ok(d) => d,
                Err(e) => {
                    eprintln!("Workload triage error: {e}");
                    return 3;
                }
            };
            let summary = render_triage_summary(&dossier);
            if let Some(dir) = &output {
                let write_res = (|| -> Result<(), String> {
                    fs::write(
                        dir.join("dossier.json"),
                        serde_json::to_vec_pretty(&dossier).map_err(|e| e.to_string())?,
                    )
                    .map_err(|e| e.to_string())?;
                    fs::write(dir.join("summary.txt"), &summary).map_err(|e| e.to_string())?;
                    fs::write(
                        dir.join("report.html"),
                        crate::butterfly_report::render_workload_triage(&dossier),
                    )
                    .map_err(|e| e.to_string())?;
                    Ok(())
                })();
                if let Err(e) = write_res {
                    eprintln!("Workload triage error: write dossier: {e}");
                    return 3;
                }
                print!("{summary}");
                println!(
                    "\nEvidence: {}\nOpen dossier: {}",
                    dir.display(),
                    dir.join("report.html").display()
                );
            } else {
                print!("{summary}");
            }
            match dossier.final_status {
                TriageStatus::Resolved => 0,
                TriageStatus::Escalated => 1,
            }
        }
    }
}
