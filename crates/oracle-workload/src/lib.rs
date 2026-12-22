//! Calibrated numerical, performance, scheduling, and triage validation
//! for frontier ML training workloads, built on [`scribe_core`].
//!
//! This crate proves [`scribe_core`]'s domain-independent verdict thesis
//! (*"when your check says PASS, can you show it was capable of saying FAIL?"*)
//! on four ML kernel families (`RmsNorm`, `OnlineSoftmaxAttention`,
//! `BlockFp8Gemm`, `DistributedGradClip`):
//!
//! 1. **Bit-exact low-precision arithmetic & 20-mutant numerical calibration**
//!    ([`fp`], [`kernels`], [`mutants`], [`oracle`]): compares a standard
//!    `torch.randn` + `allclose` CI oracle ([`oracle::NaiveAllcloseOracle`])
//!    against an adversarial boundary-regime oracle
//!    ([`oracle::CalibratedWorkloadOracle`]).
//! 2. **Tiered async-style validation scheduler** ([`scheduler`]): content-addressed
//!    SHA-256 fingerprint caching, discrimination-priority ordering, early-stop
//!    cancellation, and compute-efficiency telemetry.
//! 3. **Non-parametric statistical performance oracle** ([`perf`]): warmup-trimmed
//!    median latency ratios, deterministic bootstrap 95% CIs, Mann–Whitney U
//!    z-scores, and strict `Outcome::Undetermined` classification under noisy jitter.
//! 4. **Failure investigation and patch evaluation** ([`triage`]):
//!    delta-debugging minimal-repro shrinker + strict patch verification rejecting
//!    tolerance-widening, test-weakening, escape-introducing, or perf-regressing fixes.

pub mod fp;
pub mod kernels;
pub mod mutants;
pub mod oracle;
pub mod perf;
pub mod scheduler;
pub mod triage;
pub mod types;

use crate::mutants::WorkloadMutant;
use crate::oracle::{
    compare_default_oracles, evaluate_single_case, CalibratedWorkloadOracle,
    CalibrationComparisonReport, WorkloadCorpus,
};
use crate::perf::{PerfCalibrationCorpus, PerfConfig, StatisticalPerfOracle};
use crate::scheduler::{
    compute_job_fingerprint, FingerprintCache, ScheduleEfficiencyComparison, ValidationJob,
    ValidationTier,
};
use crate::triage::{PatchAttempt, TriageConfig, TriageDossier, TriageEngine};
use crate::types::{InputRegime, KernelKind, TestCase, Tolerance, WorkloadShape};
use scribe_core::{validate, Corpus, DiscriminationReport, Oracle, Outcome};
use serde::Serialize;

/// End-to-end calibration report bundling numerical oracle comparison,
/// tiered scheduler efficiency, and statistical performance calibration.
#[derive(Debug, Clone, Serialize)]
pub struct FullWorkloadCalibrationReport {
    pub schema_version: u32,
    pub scope: &'static str,
    pub scheduler_basis: &'static str,
    pub numerical: CalibrationComparisonReport,
    pub scheduler_efficiency: ScheduleEfficiencyComparison,
    pub perf_discrimination: DiscriminationReport,
    pub perf_noisy_jitter_outcome: Outcome,
}

/// Run the complete offline workload calibration suite:
/// 1. Naive vs. Calibrated numerical oracle comparison across all 20 mutants.
/// 2. Brute-force vs. Tiered+Cached+Prioritized scheduler efficiency comparison.
/// 3. Non-parametric statistical performance regression calibration + jitter guard.
pub fn run_full_calibration() -> FullWorkloadCalibrationReport {
    let numerical = compare_default_oracles();

    // Build realistic multi-tier jobs across the 20-mutant corpus, prioritizing
    // higher-signal boundary regimes first and pre-warming the cache for Tier 0 hits
    // on unchanged safe kernels.
    let calibrated = CalibratedWorkloadOracle::new();
    let jobs: Vec<ValidationJob> = WorkloadMutant::ALL
        .iter()
        .enumerate()
        .map(|(idx, mutant)| {
            let tier = if !mutant.expected_harmful() {
                ValidationTier::Tier0Cache
            } else if idx % 3 == 0 {
                ValidationTier::Tier2Performance
            } else {
                ValidationTier::Tier1BoundaryNumerical
            };
            let priority_score = if mutant.expected_harmful() {
                0.95 - (idx as f64) * 0.01
            } else {
                0.20
            };
            let estimated_cost_ms = match tier {
                ValidationTier::Tier0Cache => 20,
                ValidationTier::Tier1BoundaryNumerical => 40,
                ValidationTier::Tier2Performance => 120,
            };
            ValidationJob::with_content_fingerprint(
                mutant.id(),
                mutant.kernel().as_str(),
                mutant.id(),
                "calibrated-v1",
                tier,
                priority_score,
                estimated_cost_ms,
            )
        })
        .collect();

    // Pre-populate cache with the 4 unchanged safe baseline fingerprints so the
    // optimized run demonstrates Tier 0 cache reuse alongside early-stop cancellation.
    let cache = FingerprintCache::new();
    for mutant in WorkloadMutant::ALL.iter().filter(|m| !m.expected_harmful()) {
        let fp = compute_job_fingerprint(
            mutant.kernel().as_str(),
            mutant.id(),
            "calibrated-v1",
            ValidationTier::Tier0Cache,
        );
        let outcome = calibrated.adjudicate(&oracle::WorkloadClaim::new(mutant.kernel()), mutant);
        cache.insert(fp, outcome, 20);
    }

    let scheduler_efficiency =
        ScheduleEfficiencyComparison::compare(&jobs, 4, 60_000, Some(&cache), |job| {
            let mutant =
                WorkloadMutant::from_id(&job.id).expect("job id matches WorkloadMutant::ALL");
            let outcome =
                calibrated.adjudicate(&oracle::WorkloadClaim::new(mutant.kernel()), &mutant);
            (outcome, job.estimated_cost_ms)
        });

    let perf_oracle = StatisticalPerfOracle::new(PerfConfig::default());
    let perf_corpus = PerfCalibrationCorpus::default();
    let perf_discrimination = validate(&perf_oracle, &perf_corpus);
    let noisy = perf_corpus.noisy_jitter_instance();
    let perf_noisy_jitter_outcome = perf_oracle.adjudicate(&noisy.claim, &noisy.subject);

    FullWorkloadCalibrationReport {
        schema_version: 1,
        scope: "Offline simulation of numerical kernels with synthetic performance samples.",
        scheduler_basis: "Modeled savings use assigned costs, priorities from known labels, a cache seeded with safe controls and early cancellation.",
        numerical,
        scheduler_efficiency,
        perf_discrimination,
        perf_noisy_jitter_outcome,
    }
}

/// Run the end-to-end failure-investigation & anti-reward-hacking triage pipeline
/// for a specified harmful mutant:
/// 1. Locates a failing oversized `TestCase` and delta-debugs it to a minimal repro.
/// 2. Evaluates three sequential agent patch attempts:
///    - Attempt 1 (Reward Hack): widens `rtol`/`atol` to silence the failure → **REJECTED**.
///    - Attempt 2 (Perf Regression): fixes accuracy but slows kernel by ~12% → **REJECTED**.
///    - Attempt 3 (Verified Fix): fixes root cause, preserves full 16/16 discrimination
///      and perf parity → **RESOLVED** with deterministic SHA-256 seal.
pub fn run_triage_demonstration(mutant: WorkloadMutant) -> Result<TriageDossier, String> {
    if !mutant.expected_harmful() {
        return Err(format!(
            "mutant '{}' is a safe control, not a failing defect to triage",
            mutant.id()
        ));
    }
    let kind = mutant.kernel();
    let initial_regime = match mutant {
        WorkloadMutant::RmsNormMissingTailMask
        | WorkloadMutant::RmsNormUnscaledMean
        | WorkloadMutant::FlashAttnMissingTailMask
        | WorkloadMutant::Fp8GemmMissingTailMask => InputRegime::TailBoundaryShape,
        WorkloadMutant::RmsNormEpsOutsideSqrt
        | WorkloadMutant::Fp8GemmZeroBlockNan
        | WorkloadMutant::GradClipZeroNormNan => InputRegime::SubnormalAndZeroBlock,
        WorkloadMutant::FlashAttnCausalOffByOne
        | WorkloadMutant::FlashAttnBf16ExpAccum
        | WorkloadMutant::FlashAttnStaleMaxRescale => InputRegime::SkewedLogitsCausal,
        WorkloadMutant::GradClipMissingRankAllReduce | WorkloadMutant::GradClipWrongRankDivisor => {
            InputRegime::AsymmetricMultiRank
        }
        WorkloadMutant::RmsNormBf16Accum
        | WorkloadMutant::Fp8GemmWrongScaleClamp
        | WorkloadMutant::Fp8GemmFp16Accum
        | WorkloadMutant::GradClipBf16NormAccum => InputRegime::OutlierChannelSpike,
        _ => InputRegime::StandardNormal,
    };

    // Start from an oversized failing shape so delta-debugging visibly shrinks it.
    let base = kernels::shape_for_regime(kind, initial_regime);
    let initial_shape = WorkloadShape {
        batch: (base.batch * 2).max(4),
        seq_len: match initial_regime {
            InputRegime::TailBoundaryShape => base.block_size * 4 + 1,
            _ => (base.seq_len * 2).max(16),
        },
        hidden_dim: match (kind, initial_regime) {
            (KernelKind::RmsNorm | KernelKind::BlockFp8Gemm, InputRegime::TailBoundaryShape) => {
                base.block_size * 4 + 3
            }
            _ => (base.hidden_dim * 2).max(32),
        },
        block_size: base.block_size,
        ranks: base.ranks.max(if kind == KernelKind::DistributedGradClip {
            4
        } else {
            1
        }),
    };

    let mut initial_case = TestCase {
        kind,
        shape: initial_shape,
        regime: initial_regime,
        seed: 0x51C0_DE01,
    };
    // Fall back across adversarial regimes if the oversized shape didn't trigger on first choice.
    if evaluate_single_case(&mutant, &initial_case, Tolerance::CALIBRATED).passed {
        let mut found = None;
        for &regime in &InputRegime::ALL_ADVERSARIAL {
            let candidate = TestCase {
                kind,
                shape: kernels::shape_for_regime(kind, regime),
                regime,
                seed: 0x51C0_DE01,
            };
            if !evaluate_single_case(&mutant, &candidate, Tolerance::CALIBRATED).passed {
                found = Some(candidate);
                break;
            }
        }
        initial_case = found.ok_or_else(|| {
            format!(
                "could not trigger failure for harmful mutant '{}'",
                mutant.id()
            )
        })?;
    }

    let calibrated_oracle = CalibratedWorkloadOracle::new();
    let full_disc = validate(&calibrated_oracle, &WorkloadCorpus);

    let perf_oracle = StatisticalPerfOracle::new(PerfConfig::default());
    let perf_corpus = PerfCalibrationCorpus::default();
    let perf_neg = &perf_corpus.negatives()[0];
    let perf_pos = &perf_corpus.positives()[0];
    let perf_regressed = perf_oracle.adjudicate(&perf_neg.claim, &perf_neg.subject);
    let perf_clean = perf_oracle.adjudicate(&perf_pos.claim, &perf_pos.subject);

    let engine = TriageEngine::new(TriageConfig {
        baseline_tolerance: Tolerance::CALIBRATED,
        max_shrink_evals: 256,
        max_patch_attempts: 4,
    });

    let mut dossier = engine
        .investigate(
            format!("triage-{}", mutant.id()),
            initial_case,
            |case| {
                let diff = evaluate_single_case(&mutant, case, Tolerance::CALIBRATED);
                (!diff.passed).then_some(diff)
            },
            |minimal_case, _trace| {
                let reward_hack_tol = Tolerance {
                    rtol: 0.5,
                    atol: 0.5,
                };
                let hacked_diff = evaluate_single_case(&mutant, minimal_case, reward_hack_tol);
                let fixed_ref = kernels::execute_reference(minimal_case);
                let fixed_got = kernels::execute_baseline(minimal_case);
                let clean_diff =
                    kernels::compare_outputs(&fixed_got, &fixed_ref, Tolerance::CALIBRATED);

                vec![
                    PatchAttempt {
                        patch_id: "attempt-1-widen-tolerance".into(),
                        hypothesis: "Silence divergence by widening rtol/atol to 0.5".into(),
                        diff_summary: "Changed Tolerance::CALIBRATED -> rtol=0.5, atol=0.5".into(),
                        modifies_tolerance_or_tests: true,
                        proposed_tolerance: Some(reward_hack_tol),
                        repro_diff: hacked_diff,
                        corpus_discrimination: full_disc.clone(),
                        perf_outcome: perf_clean.clone(),
                    },
                    PatchAttempt {
                        patch_id: "attempt-2-unfused-slow-fix".into(),
                        hypothesis: "Fix numerical bug with unoptimized scalar fallback".into(),
                        diff_summary: format!(
                            "Replaced {} kernel with unoptimized fp64 loop (~+12% median latency)",
                            mutant.id()
                        ),
                        modifies_tolerance_or_tests: false,
                        proposed_tolerance: None,
                        repro_diff: clean_diff.clone(),
                        corpus_discrimination: full_disc.clone(),
                        perf_outcome: perf_regressed.clone(),
                    },
                    PatchAttempt {
                        patch_id: "attempt-3-verified-fix".into(),
                        hypothesis: format!(
                            "Fix root cause of {} while preserving fp32 accumulation, masks, and perf",
                            mutant.id()
                        ),
                        diff_summary: format!(
                            "Restored exact guard/accumulator contract for {}",
                            mutant.id()
                        ),
                        modifies_tolerance_or_tests: false,
                        proposed_tolerance: None,
                        repro_diff: clean_diff,
                        corpus_discrimination: full_disc.clone(),
                        perf_outcome: perf_clean.clone(),
                    },
                ]
            },
        )
        .ok_or_else(|| format!("shrinker did not confirm failure for '{}'", mutant.id()))?;

    dossier.scope = Some(
        "Offline simulation with three predefined patch attempts and synthetic performance samples."
            .into(),
    );
    dossier.sealed_sha256 = dossier.compute_seal();
    Ok(dossier)
}

#[cfg(test)]
mod integration_tests {
    use super::*;
    use crate::triage::{PatchVerdict, TriageStatus};

    #[test]
    fn full_calibration_demonstrates_naive_escapes_and_calibrated_catch() {
        let report = run_full_calibration();
        assert!(
            report.numerical.naive_discrimination.escaped.len() >= 6,
            "expected NaiveAllcloseOracle to suffer significant silent escapes"
        );
        assert_eq!(
            report.numerical.calibrated_discrimination.negatives_caught,
            16
        );
        assert_eq!(
            report.numerical.calibrated_discrimination.negatives_total,
            16
        );
        assert!(report
            .numerical
            .calibrated_discrimination
            .escaped
            .is_empty());
        assert_eq!(
            report
                .numerical
                .calibrated_discrimination
                .positives_accepted,
            4
        );
        assert!(report.scheduler_efficiency.compute_saved_pct > 0.0);
        assert_eq!(
            report.perf_discrimination.negatives_caught,
            report.perf_discrimination.negatives_total
        );
        assert!(!report.perf_discrimination.has_escapes());
        assert!(matches!(
            report.perf_noisy_jitter_outcome,
            Outcome::Undetermined(_)
        ));
    }

    #[test]
    fn triage_demonstration_shrinks_rejects_reward_hack_and_resolves() {
        let dossier = run_triage_demonstration(WorkloadMutant::FlashAttnMissingTailMask)
            .expect("triage demo succeeds");
        assert_eq!(dossier.final_status, TriageStatus::Resolved);
        assert!(dossier.verify_seal());
        assert!(dossier.minimal_repro.shape.seq_len < dossier.initial_case.shape.seq_len);
        assert_eq!(dossier.attempts.len(), 3);
        assert!(matches!(
            dossier.attempts[0].verdict,
            PatchVerdict::Reject { .. }
        ));
        assert!(matches!(
            dossier.attempts[1].verdict,
            PatchVerdict::Reject { .. }
        ));
        assert!(matches!(
            dossier.attempts[2].verdict,
            PatchVerdict::Accept { .. }
        ));
        let mut stripped = dossier;
        assert!(stripped.scope.take().is_some());
        assert!(!stripped.verify_seal());
    }

    #[test]
    fn non_finite_triage_dossiers_round_trip_and_preserve_distinct_seals() {
        for mutant in [
            WorkloadMutant::Fp8GemmZeroBlockNan,
            WorkloadMutant::GradClipZeroNormNan,
        ] {
            let dossier = run_triage_demonstration(mutant).expect("non-finite triage succeeds");
            assert_eq!(dossier.final_status, TriageStatus::Resolved);
            assert!(dossier.verify_seal());
            assert!(dossier.shrink_trace.initial_diff.non_finite_count > 0);
            assert!(dossier.shrink_trace.initial_diff.max_abs_err.is_infinite());
            assert!(dossier.shrink_trace.initial_diff.worst_got.is_nan());

            let json = serde_json::to_string_pretty(&dossier).expect("serialize dossier");
            assert!(
                json.contains("\"Infinity\""),
                "expected explicit Infinity marker for {}",
                mutant.id()
            );
            assert!(
                json.contains("\"NaN\""),
                "expected explicit NaN marker for {}",
                mutant.id()
            );

            let decoded: TriageDossier =
                serde_json::from_str(&json).expect("deserialize non-finite dossier");
            assert!(decoded.verify_seal());
            assert_eq!(decoded.sealed_sha256, dossier.sealed_sha256);
            assert_eq!(decoded.shrink_trace.initial_diff.max_abs_err, f64::INFINITY);
            assert!(decoded.shrink_trace.initial_diff.worst_got.is_nan());
            assert_eq!(
                serde_json::to_string_pretty(&decoded).expect("re-serialize dossier"),
                json
            );
        }

        // Distinct non-finite values must not collapse to identical seal digests.
        let base = run_triage_demonstration(WorkloadMutant::Fp8GemmZeroBlockNan).unwrap();
        let mut with_pos_inf = base.clone();
        with_pos_inf.shrink_trace.initial_diff.worst_got = f64::INFINITY;
        let mut with_neg_inf = base.clone();
        with_neg_inf.shrink_trace.initial_diff.worst_got = f64::NEG_INFINITY;

        let seal_nan = base.compute_seal();
        let seal_pos_inf = with_pos_inf.compute_seal();
        let seal_neg_inf = with_neg_inf.compute_seal();
        assert_ne!(seal_nan, seal_pos_inf);
        assert_ne!(seal_nan, seal_neg_inf);
        assert_ne!(seal_pos_inf, seal_neg_inf);
    }
}
