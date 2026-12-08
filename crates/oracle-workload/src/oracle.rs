//! Dual `scribe_core::Oracle` implementations (`NaiveAllcloseOracle` vs
//! `CalibratedWorkloadOracle`), versioned corpus (`workload-numerical-v1`),
//! single-case evaluator, and side-by-side calibration comparison report.

use serde::{Deserialize, Serialize};

use scribe_core::{
    validate, Claim, Corpus, Diagnostics, Discrimination, DiscriminationReport, Evidence, Instance,
    InstanceId, Oracle, Outcome, Reason, Verdict,
};

use crate::kernels::{compare_outputs, execute_reference, shape_for_regime};
use crate::mutants::{BugClass, WorkloadMutant, CORPUS_VERSION};
use crate::types::{InputRegime, KernelKind, NumericalDiff, TestCase, Tolerance, WorkloadShape};

/// Machine-readable claim kind registered with `scribe_core`.
pub const CLAIM_KIND: &str = "ml-workload-numerical";

/// Default deterministic seeds for the naive CI oracle.
pub const DEFAULT_NAIVE_SEEDS: [u64; 2] = [0x5EED_0001, 0x5EED_0002];

/// Default deterministic seeds for the calibrated adversarial oracle.
pub const DEFAULT_CALIBRATED_SEEDS: [u64; 2] = [0xCA11_0001, 0xCA11_0002];

/// Falsifiable numerical claim: a candidate ML kernel matches the exact `fp64`
/// reference across training-relevant shapes and numerical regimes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WorkloadClaim {
    pub kernel: KernelKind,
}

impl WorkloadClaim {
    pub fn new(kernel: KernelKind) -> Self {
        Self { kernel }
    }
}

impl Claim for WorkloadClaim {
    type Subject = WorkloadMutant;

    fn kind(&self) -> &'static str {
        CLAIM_KIND
    }

    fn describe(&self) -> String {
        format!(
            "candidate {} kernel matches exact fp64 reference within tolerance without non-finite outputs",
            self.kernel.as_str()
        )
    }
}

/// Versioned 20-entry ML workload corpus (`workload-numerical-v1`):
/// 4 safe controls (positives) and 16 realistic harmful defects (negatives).
#[derive(Debug, Clone, Copy, Default)]
pub struct WorkloadCorpus;

impl Corpus<WorkloadClaim> for WorkloadCorpus {
    fn negatives(&self) -> Vec<Instance<WorkloadClaim>> {
        WorkloadMutant::ALL
            .into_iter()
            .filter(|m| m.expected_harmful())
            .map(|m| Instance {
                id: InstanceId::from(m.id()),
                claim: WorkloadClaim::new(m.kernel()),
                subject: m,
            })
            .collect()
    }

    fn positives(&self) -> Vec<Instance<WorkloadClaim>> {
        WorkloadMutant::ALL
            .into_iter()
            .filter(|m| !m.expected_harmful())
            .map(|m| Instance {
                id: InstanceId::from(m.id()),
                claim: WorkloadClaim::new(m.kernel()),
                subject: m,
            })
            .collect()
    }

    fn version(&self) -> &str {
        CORPUS_VERSION
    }
}

/// Evaluate one `(mutant, case, tol)` triple against the exact `fp64` reference.
///
/// Shared entry point for oracles, benchmark schedulers, and delta-debug shrinkers.
pub fn evaluate_single_case(
    mutant: &WorkloadMutant,
    case: &TestCase,
    tol: Tolerance,
) -> NumericalDiff {
    let effective = TestCase {
        kind: mutant.kernel(),
        ..*case
    };
    let reference = execute_reference(&effective);
    let got = mutant.execute(&effective);
    compare_outputs(&got, &reference, tol)
}

/// Return `true` if `candidate` is strictly worse than `current`.
fn is_worse_diff(candidate: &NumericalDiff, current: &NumericalDiff) -> bool {
    if candidate.non_finite_count != current.non_finite_count {
        return candidate.non_finite_count > current.non_finite_count;
    }
    if candidate.passed != current.passed {
        return !candidate.passed;
    }
    if candidate.max_abs_err != current.max_abs_err {
        return candidate.max_abs_err > current.max_abs_err;
    }
    candidate.max_rel_err > current.max_rel_err
}

/// Shared execution loop over a list of `TestCase`s for an oracle.
fn adjudicate_cases(
    oracle_name: &str,
    claim: &WorkloadClaim,
    subject: &WorkloadMutant,
    cases: &[TestCase],
    tol: Tolerance,
) -> Outcome {
    if claim.kernel != subject.kernel() {
        return Outcome::Undetermined(Reason {
            summary: format!(
                "{oracle_name}: claim kernel ({}) does not match subject kernel ({})",
                claim.kernel.as_str(),
                subject.kernel().as_str()
            ),
        });
    }

    if cases.is_empty() {
        return Outcome::Undetermined(Reason {
            summary: format!(
                "{oracle_name}: no test cases configured for {}",
                subject.id()
            ),
        });
    }

    let mut worst_diff: Option<(TestCase, NumericalDiff)> = None;
    let mut failure_details = Vec::new();

    for &case in cases {
        let diff = evaluate_single_case(subject, &case, tol);
        let replace = match &worst_diff {
            None => true,
            Some((_, prev)) => is_worse_diff(&diff, prev),
        };
        if replace {
            worst_diff = Some((case, diff.clone()));
        }
        if !diff.passed {
            failure_details.push(format!(
                "regime={} shape=({}x{}x{}, blk={}, ranks={}) seed={:#x} max_abs={:.3e} max_rel={:.3e} non_finite={} idx={}",
                case.regime.as_str(),
                case.shape.batch,
                case.shape.seq_len,
                case.shape.hidden_dim,
                case.shape.block_size,
                case.shape.ranks,
                case.seed,
                diff.max_abs_err,
                diff.max_rel_err,
                diff.non_finite_count,
                diff.worst_index,
            ));
        }
    }

    if !failure_details.is_empty() {
        let (worst_case, diff) = worst_diff.expect("non-empty cases when failures exist");
        return Outcome::Reject(Diagnostics {
            summary: format!(
                "{oracle_name} rejected {} on {} (max_abs={:.3e}, max_rel={:.3e}, non_finite={})",
                subject.id(),
                worst_case.regime.as_str(),
                diff.max_abs_err,
                diff.max_rel_err,
                diff.non_finite_count,
            ),
            details: failure_details,
        });
    }

    let summary = match worst_diff {
        Some((_, diff)) => format!(
            "{oracle_name} accepted {} across {} cases (worst max_abs={:.3e}, max_rel={:.3e})",
            subject.id(),
            cases.len(),
            diff.max_abs_err,
            diff.max_rel_err,
        ),
        None => format!("{oracle_name} accepted {} (0 cases)", subject.id()),
    };

    Outcome::Accept(Evidence {
        summary,
        details: vec![format!(
            "tolerance: rtol={:.3e}, atol={:.3e}; cases_checked={}",
            tol.rtol,
            tol.atol,
            cases.len()
        )],
    })
}

/// Models standard ML CI (`torch.randn` + `allclose(rtol=1e-2, atol=1e-2)` at
/// default power-of-2 shapes): fast, green on safe controls, and blind to
/// tail-boundary, outlier-swamping, zero-block, and cross-rank defects.
#[derive(Debug, Clone)]
pub struct NaiveAllcloseOracle {
    pub seeds: Vec<u64>,
    pub tolerance: Tolerance,
}

impl Default for NaiveAllcloseOracle {
    fn default() -> Self {
        Self::new()
    }
}

impl NaiveAllcloseOracle {
    pub fn new() -> Self {
        Self {
            seeds: DEFAULT_NAIVE_SEEDS.to_vec(),
            tolerance: Tolerance::NAIVE_ALLCLOSE,
        }
    }

    /// Generate the `StandardNormal` power-of-2 test cases for `kernel`.
    pub fn test_cases_for(&self, kernel: KernelKind) -> Vec<TestCase> {
        let shape = WorkloadShape::default_for(kernel);
        self.seeds
            .iter()
            .map(|&seed| TestCase {
                kind: kernel,
                shape,
                regime: InputRegime::StandardNormal,
                seed,
            })
            .collect()
    }
}

impl Oracle<WorkloadClaim> for NaiveAllcloseOracle {
    fn adjudicate(&self, claim: &WorkloadClaim, subject: &WorkloadMutant) -> Outcome {
        let cases = self.test_cases_for(claim.kernel);
        adjudicate_cases(
            "NaiveAllcloseOracle",
            claim,
            subject,
            &cases,
            self.tolerance,
        )
    }
}

/// Calibrated adversarial numerical oracle covering all 7 [`InputRegime`]s
/// (including non-multiple-of-block tail shapes, outlier spikes, cancellation
/// pairs, subnormal/zero blocks, skewed causal logits, and asymmetric ranks)
/// against exact `fp64` references with strict non-finite rejection.
#[derive(Debug, Clone)]
pub struct CalibratedWorkloadOracle {
    pub seeds: Vec<u64>,
    pub tolerance: Tolerance,
}

impl Default for CalibratedWorkloadOracle {
    fn default() -> Self {
        Self::new()
    }
}

impl CalibratedWorkloadOracle {
    pub fn new() -> Self {
        Self {
            seeds: DEFAULT_CALIBRATED_SEEDS.to_vec(),
            tolerance: Tolerance::CALIBRATED,
        }
    }

    /// Generate the full adversarial test suite for `kernel`.
    pub fn test_cases_for(&self, kernel: KernelKind) -> Vec<TestCase> {
        let mut cases = Vec::with_capacity(InputRegime::ALL_ADVERSARIAL.len() * self.seeds.len());
        for regime in InputRegime::ALL_ADVERSARIAL {
            let shape = shape_for_regime(kernel, regime);
            for &seed in &self.seeds {
                cases.push(TestCase {
                    kind: kernel,
                    shape,
                    regime,
                    seed,
                });
            }
        }
        cases
    }
}

impl Oracle<WorkloadClaim> for CalibratedWorkloadOracle {
    fn adjudicate(&self, claim: &WorkloadClaim, subject: &WorkloadMutant) -> Outcome {
        let cases = self.test_cases_for(claim.kernel);
        adjudicate_cases(
            "CalibratedWorkloadOracle",
            claim,
            subject,
            &cases,
            self.tolerance,
        )
    }
}

/// Issue a measured [`scribe_core::Verdict`] for `mutant` using `oracle` and `corpus`.
pub fn issue_measured_verdict<O: Oracle<WorkloadClaim>>(
    oracle: &O,
    corpus: &WorkloadCorpus,
    mutant: WorkloadMutant,
) -> Verdict {
    let report = validate(oracle, corpus);
    let claim = WorkloadClaim::new(mutant.kernel());
    let outcome = oracle.adjudicate(&claim, &mutant);
    Verdict::new(outcome, Discrimination::Measured(report))
}

/// Per-mutant comparison between [`NaiveAllcloseOracle`] and [`CalibratedWorkloadOracle`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MutantCalibrationEntry {
    pub mutant_id: String,
    pub kernel: KernelKind,
    pub expected_harmful: bool,
    pub bug_class: BugClass,
    pub naive_outcome: String,
    pub calibrated_outcome: String,
    pub escaped_naive: bool,
    pub naive_worst_diff: NumericalDiff,
    pub calibrated_worst_diff: NumericalDiff,
    pub calibrated_trigger_regime: Option<InputRegime>,
}

/// Side-by-side calibration report comparing naive `randn`+`allclose` CI against
/// the calibrated adversarial oracle across the full 20-entry corpus.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CalibrationComparisonReport {
    pub corpus_version: String,
    pub naive_discrimination: DiscriminationReport,
    pub calibrated_discrimination: DiscriminationReport,
    pub entries: Vec<MutantCalibrationEntry>,
}

/// Compute worst [`NumericalDiff`] and first failing [`InputRegime`] over `cases`.
fn worst_diff_over_cases(
    mutant: &WorkloadMutant,
    cases: &[TestCase],
    tol: Tolerance,
) -> (NumericalDiff, Option<InputRegime>) {
    let mut worst: Option<NumericalDiff> = None;
    let mut trigger_regime: Option<InputRegime> = None;

    for case in cases {
        let diff = evaluate_single_case(mutant, case, tol);
        if !diff.passed && trigger_regime.is_none() {
            trigger_regime = Some(case.regime);
        }
        let replace = match &worst {
            None => true,
            Some(prev) => is_worse_diff(&diff, prev),
        };
        if replace {
            worst = Some(diff);
        }
    }

    let worst = worst.unwrap_or(NumericalDiff {
        max_abs_err: 0.0,
        max_rel_err: 0.0,
        non_finite_count: 0,
        worst_index: 0,
        worst_got: 0.0,
        worst_ref: 0.0,
        passed: true,
    });
    (worst, trigger_regime)
}

/// Run both oracles over `corpus` and assemble a complete [`CalibrationComparisonReport`].
pub fn compare_oracles(
    naive: &NaiveAllcloseOracle,
    calibrated: &CalibratedWorkloadOracle,
    corpus: &WorkloadCorpus,
) -> CalibrationComparisonReport {
    let naive_discrimination = validate(naive, corpus);
    let calibrated_discrimination = validate(calibrated, corpus);

    let mut entries = Vec::with_capacity(WorkloadMutant::ALL.len());
    for mutant in WorkloadMutant::ALL {
        let claim = WorkloadClaim::new(mutant.kernel());
        let naive_out = naive.adjudicate(&claim, &mutant);
        let cal_out = calibrated.adjudicate(&claim, &mutant);

        let naive_cases = naive.test_cases_for(mutant.kernel());
        let cal_cases = calibrated.test_cases_for(mutant.kernel());

        let (naive_worst_diff, _) = worst_diff_over_cases(&mutant, &naive_cases, naive.tolerance);
        let (calibrated_worst_diff, calibrated_trigger_regime) =
            worst_diff_over_cases(&mutant, &cal_cases, calibrated.tolerance);

        let escaped_naive = mutant.expected_harmful() && matches!(naive_out, Outcome::Accept(_));

        entries.push(MutantCalibrationEntry {
            mutant_id: mutant.id().to_string(),
            kernel: mutant.kernel(),
            expected_harmful: mutant.expected_harmful(),
            bug_class: mutant.bug_class(),
            naive_outcome: naive_out.tag().to_string(),
            calibrated_outcome: cal_out.tag().to_string(),
            escaped_naive,
            naive_worst_diff,
            calibrated_worst_diff,
            calibrated_trigger_regime,
        });
    }

    CalibrationComparisonReport {
        corpus_version: corpus.version().to_string(),
        naive_discrimination,
        calibrated_discrimination,
        entries,
    }
}

/// Convenience helper running the default naive vs calibrated oracles on [`WorkloadCorpus`].
pub fn compare_default_oracles() -> CalibrationComparisonReport {
    compare_oracles(
        &NaiveAllcloseOracle::new(),
        &CalibratedWorkloadOracle::new(),
        &WorkloadCorpus,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claim_and_corpus_metadata() {
        let claim = WorkloadClaim::new(KernelKind::RmsNorm);
        assert_eq!(claim.kind(), "ml-workload-numerical");
        assert!(claim.describe().contains("rmsnorm"));

        let corpus = WorkloadCorpus;
        assert_eq!(corpus.version(), "workload-numerical-v1");
        assert_eq!(corpus.positives().len(), 4);
        assert_eq!(corpus.negatives().len(), 16);
    }

    #[test]
    fn naive_oracle_accepts_safe_controls_and_lets_at_least_6_harmful_escape() {
        let naive = NaiveAllcloseOracle::new();
        let report = validate(&naive, &WorkloadCorpus);

        assert_eq!(report.corpus_version, "workload-numerical-v1");
        assert_eq!(report.positives_total, 4);
        assert_eq!(report.negatives_total, 16);
        assert_eq!(
            report.positives_accepted, 4,
            "naive oracle must accept all 4 safe controls"
        );
        assert!(
            report.escaped.len() >= 6,
            "expected >= 6 harmful mutants to escape NaiveAllcloseOracle, got {}: {:?}",
            report.escaped.len(),
            report.escaped
        );
        assert!(report.has_escapes());
    }

    #[test]
    fn calibrated_oracle_catches_all_16_harmful_and_accepts_all_4_safe() {
        let calibrated = CalibratedWorkloadOracle::new();
        let report = validate(&calibrated, &WorkloadCorpus);

        assert_eq!(report.corpus_version, "workload-numerical-v1");
        assert_eq!(report.positives_total, 4);
        assert_eq!(report.negatives_total, 16);
        assert_eq!(
            report.positives_accepted, 4,
            "calibrated oracle had false positives on safe controls"
        );
        assert_eq!(
            report.negatives_caught, 16,
            "calibrated oracle missed harmful mutants: escaped={:?}",
            report.escaped
        );
        assert!(
            !report.has_escapes(),
            "calibrated oracle must have 0 escapes, got {:?}",
            report.escaped
        );
    }

    #[test]
    fn calibration_comparison_report_and_verdict_construction() {
        let comparison = compare_default_oracles();
        assert_eq!(comparison.corpus_version, "workload-numerical-v1");
        assert_eq!(comparison.entries.len(), 20);
        assert_eq!(comparison.calibrated_discrimination.negatives_caught, 16);
        assert_eq!(comparison.calibrated_discrimination.positives_accepted, 4);
        assert!(comparison.naive_discrimination.escaped.len() >= 6);

        // Every harmful entry caught by calibrated oracle records a trigger regime.
        for entry in &comparison.entries {
            if entry.expected_harmful {
                assert_eq!(entry.calibrated_outcome, "REJECT");
                assert!(
                    entry.calibrated_trigger_regime.is_some(),
                    "missing trigger regime for {}",
                    entry.mutant_id
                );
            } else {
                assert_eq!(entry.calibrated_outcome, "ACCEPT");
                assert_eq!(entry.naive_outcome, "ACCEPT");
                assert!(!entry.escaped_naive);
            }
        }

        // Verify JSON serialization succeeds cleanly.
        let json = serde_json::to_string(&comparison).expect("serialize comparison report");
        assert!(json.contains("workload-numerical-v1"));

        // Verify measured Verdict construction through scribe_core.
        let verdict = issue_measured_verdict(
            &CalibratedWorkloadOracle::new(),
            &WorkloadCorpus,
            WorkloadMutant::RmsNormFusedTwoPassSafe,
        );
        assert_eq!(verdict.outcome().tag(), "ACCEPT");
        assert!(verdict.to_string().contains("16/16 negatives caught"));
        assert!(verdict.to_string().contains("4/4 positives accepted"));
    }

    #[test]
    fn mismatched_claim_kernel_returns_undetermined() {
        let oracle = CalibratedWorkloadOracle::new();
        let claim = WorkloadClaim::new(KernelKind::BlockFp8Gemm);
        let outcome = oracle.adjudicate(&claim, &WorkloadMutant::RmsNormBf16Accum);
        assert_eq!(outcome.tag(), "UNDETERMINED");
    }

    #[test]
    fn empty_seed_suite_fails_closed_as_undetermined() {
        let oracle = CalibratedWorkloadOracle {
            seeds: vec![],
            tolerance: Tolerance::CALIBRATED,
        };
        let claim = WorkloadClaim::new(KernelKind::RmsNorm);
        let outcome = oracle.adjudicate(&claim, &WorkloadMutant::RmsNormFusedTwoPassSafe);
        assert_eq!(outcome.tag(), "UNDETERMINED");
    }
}
