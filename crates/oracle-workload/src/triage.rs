//! Autonomous failure-investigation, delta-debugging reproducer minimization,
//! and anti-reward-hacking fix-verification triage engine.
//!
//! Models a two-phase frontier-training incident loop:
//! 1. **Minimal reproducer shrinking** (`shrink_failing_case`): reduces tensor
//!    and distributed workload dimensions (`batch`, `ranks`, `seq_len`,
//!    `hidden_dim`) while preserving `block_size` tail-boundary alignment when
//!    applicable.
//! 2. **Anti-reward-hacking patch verification** (`verify_patch_attempt` /
//!    [`TriageEngine`]): rejects tolerance widening, test/tolerance tampering,
//!    corpus escapes, unfixed reproducers, and performance regressions before
//!    sealing an auditable SHA-256 [`TriageDossier`].

use std::fmt::Write as _;

use scribe_core::{DiscriminationReport, Outcome};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::types::{InputRegime, KernelKind, NumericalDiff, TestCase, Tolerance, WorkloadShape};

/// Default evaluation budget for [`shrink_failing_case`].
pub const DEFAULT_SHRINK_MAX_EVALS: usize = 512;

/// One accepted reduction step recorded during delta-debugging.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShrinkStep {
    pub dimension: String,
    pub from_value: usize,
    pub to_value: usize,
    pub eval_index: usize,
    #[serde(with = "crate::types::serde_f64")]
    pub max_abs_err: f64,
    #[serde(with = "crate::types::serde_f64")]
    pub max_rel_err: f64,
}

/// Complete audit trail of reproducer minimization.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShrinkTrace {
    pub initial_shape: WorkloadShape,
    pub minimized_shape: WorkloadShape,
    pub evaluations_spent: usize,
    pub steps: Vec<ShrinkStep>,
    pub initial_diff: NumericalDiff,
    pub smallest_failing_diff: NumericalDiff,
}

impl ShrinkTrace {
    /// Ratio of initial element volume (`batch * seq_len * hidden_dim * ranks`)
    /// to minimized volume.
    pub fn volume_reduction_ratio(&self) -> f64 {
        let initial_vol = shape_volume(self.initial_shape) as f64;
        let min_vol = shape_volume(self.minimized_shape).max(1) as f64;
        initial_vol / min_vol
    }
}

fn shape_volume(s: WorkloadShape) -> usize {
    s.batch
        .saturating_mul(s.seq_len)
        .saturating_mul(s.hidden_dim)
        .saturating_mul(s.ranks)
}

/// Shrink a failing [`TestCase`] to a minimal failing reproducer using the
/// default evaluation budget ([`DEFAULT_SHRINK_MAX_EVALS`]).
///
/// Returns `None` if `initial` does not fail under `fails`.
pub fn shrink_failing_case<F>(initial: &TestCase, fails: F) -> Option<(TestCase, ShrinkTrace)>
where
    F: Fn(&TestCase) -> Option<NumericalDiff>,
{
    shrink_failing_case_with_budget(initial, DEFAULT_SHRINK_MAX_EVALS, fails)
}

/// Shrink a failing [`TestCase`] with an explicit maximum evaluation budget.
///
/// Shrinking proceeds across `batch`, `ranks`, `seq_len`, and `hidden_dim`
/// until a fixed point is reached or `max_evals` is exhausted. For `seq_len`
/// and `hidden_dim`, when `dim > block_size`, block-count binary search
/// preserves the residue class `dim % block_size` first (so `TailBoundaryShape`
/// bugs like `seq_len = 129` with `block_size = 8` shrink directly to
/// `block_size + 1 = 9` without getting deflected by aligned multiples).
pub fn shrink_failing_case_with_budget<F>(
    initial: &TestCase,
    max_evals: usize,
    fails: F,
) -> Option<(TestCase, ShrinkTrace)>
where
    F: Fn(&TestCase) -> Option<NumericalDiff>,
{
    if max_evals == 0 {
        return None;
    }

    let mut evals = 1usize;
    let initial_diff = eval_failing(&fails, initial)?;

    let mut current = *initial;
    let mut current_diff = initial_diff.clone();
    let mut steps = Vec::new();

    loop {
        let before = current.shape;

        shrink_scalar_dim(
            "batch",
            &mut current,
            &mut current_diff,
            &mut evals,
            max_evals,
            &mut steps,
            &fails,
            |s| s.batch,
            |s, v| s.batch = v,
            &[1],
        );

        shrink_scalar_dim(
            "ranks",
            &mut current,
            &mut current_diff,
            &mut evals,
            max_evals,
            &mut steps,
            &fails,
            |s| s.ranks,
            |s, v| s.ranks = v,
            &[1, 2],
        );

        shrink_blocked_dim(
            "seq_len",
            &mut current,
            &mut current_diff,
            &mut evals,
            max_evals,
            &mut steps,
            &fails,
            |s| s.seq_len,
            |s, v| s.seq_len = v,
        );

        shrink_blocked_dim(
            "hidden_dim",
            &mut current,
            &mut current_diff,
            &mut evals,
            max_evals,
            &mut steps,
            &fails,
            |s| s.hidden_dim,
            |s, v| s.hidden_dim = v,
        );

        if current.shape == before || evals >= max_evals {
            break;
        }
    }

    let trace = ShrinkTrace {
        initial_shape: initial.shape,
        minimized_shape: current.shape,
        evaluations_spent: evals,
        steps,
        initial_diff,
        smallest_failing_diff: current_diff,
    };
    Some((current, trace))
}

fn eval_failing<F>(fails: &F, case: &TestCase) -> Option<NumericalDiff>
where
    F: Fn(&TestCase) -> Option<NumericalDiff>,
{
    fails(case).filter(|d| !d.passed || d.non_finite_count > 0)
}

#[allow(clippy::too_many_arguments)]
fn try_candidate<F, Get, Set>(
    dim_name: &str,
    candidate_val: usize,
    current: &mut TestCase,
    current_diff: &mut NumericalDiff,
    evals: &mut usize,
    max_evals: usize,
    steps: &mut Vec<ShrinkStep>,
    fails: &F,
    get: &Get,
    set: &Set,
) -> bool
where
    F: Fn(&TestCase) -> Option<NumericalDiff>,
    Get: Fn(&WorkloadShape) -> usize,
    Set: Fn(&mut WorkloadShape, usize),
{
    let cur_val = get(&current.shape);
    if candidate_val == 0 || candidate_val >= cur_val || *evals >= max_evals {
        return false;
    }
    let mut probe = *current;
    set(&mut probe.shape, candidate_val);
    *evals += 1;
    if let Some(diff) = eval_failing(fails, &probe) {
        steps.push(ShrinkStep {
            dimension: dim_name.to_string(),
            from_value: cur_val,
            to_value: candidate_val,
            eval_index: *evals,
            max_abs_err: diff.max_abs_err,
            max_rel_err: diff.max_rel_err,
        });
        *current = probe;
        *current_diff = diff;
        true
    } else {
        false
    }
}

#[allow(clippy::too_many_arguments)]
fn shrink_scalar_dim<F, Get, Set>(
    dim_name: &str,
    current: &mut TestCase,
    current_diff: &mut NumericalDiff,
    evals: &mut usize,
    max_evals: usize,
    steps: &mut Vec<ShrinkStep>,
    fails: &F,
    get: Get,
    set: Set,
    greedy_probes: &[usize],
) where
    F: Fn(&TestCase) -> Option<NumericalDiff>,
    Get: Fn(&WorkloadShape) -> usize,
    Set: Fn(&mut WorkloadShape, usize),
{
    let mut lo = 1usize;
    for &probe in greedy_probes {
        if probe < get(&current.shape) {
            if try_candidate(
                dim_name,
                probe,
                current,
                current_diff,
                evals,
                max_evals,
                steps,
                fails,
                &get,
                &set,
            ) {
                if probe == 1 {
                    return;
                }
            } else {
                lo = lo.max(probe + 1);
            }
        }
    }

    // Binary search in [lo, cur) for the smallest failing value.
    while lo < get(&current.shape) && *evals < max_evals {
        let hi = get(&current.shape);
        let mid = lo + (hi - lo) / 2;
        if mid == hi {
            break;
        }
        if try_candidate(
            dim_name,
            mid,
            current,
            current_diff,
            evals,
            max_evals,
            steps,
            fails,
            &get,
            &set,
        ) {
            // `current` shrunk to `mid`; continue searching [lo, mid).
        } else {
            lo = mid + 1;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn shrink_blocked_dim<F, Get, Set>(
    dim_name: &str,
    current: &mut TestCase,
    current_diff: &mut NumericalDiff,
    evals: &mut usize,
    max_evals: usize,
    steps: &mut Vec<ShrinkStep>,
    fails: &F,
    get: Get,
    set: Set,
) where
    F: Fn(&TestCase) -> Option<NumericalDiff>,
    Get: Fn(&WorkloadShape) -> usize,
    Set: Fn(&mut WorkloadShape, usize),
{
    let block = current.shape.block_size.max(1);
    let cur = get(&current.shape);

    // Phase 1: alignment-preserving block-count binary search.
    // Represents `dim = k * block + rem` and minimizes `k >= 1` while keeping
    // the exact tail remainder `rem` intact.
    if cur > block {
        let rem = cur % block;
        let k_max = cur / block;
        if k_max > 1 {
            // Greedy jump to k = 1 (e.g., 129 = 16*8 + 1 -> 1*8 + 1 = 9).
            let one_block_val = block + rem;
            if !try_candidate(
                dim_name,
                one_block_val,
                current,
                current_diff,
                evals,
                max_evals,
                steps,
                fails,
                &get,
                &set,
            ) {
                let mut k_lo = 2usize;
                while k_lo < get(&current.shape) / block && *evals < max_evals {
                    let k_hi = get(&current.shape) / block;
                    let k_mid = k_lo + (k_hi - k_lo) / 2;
                    let cand = k_mid * block + rem;
                    if try_candidate(
                        dim_name,
                        cand,
                        current,
                        current_diff,
                        evals,
                        max_evals,
                        steps,
                        fails,
                        &get,
                        &set,
                    ) {
                        // Shrunk to k_mid * block + rem.
                    } else {
                        k_lo = k_mid + 1;
                    }
                }
            }
        }
    }

    // Phase 2: if still in TailBoundaryShape with `rem > 1`, try shrinking the
    // tail remainder down to `block + 1` (e.g., block + 3 -> block + 1).
    let cur_after_p1 = get(&current.shape);
    if current.regime == InputRegime::TailBoundaryShape && cur_after_p1 > block + 1 {
        let rem = cur_after_p1 % block;
        if rem > 1 {
            let k = cur_after_p1 / block;
            let minimal_tail = k * block + 1;
            try_candidate(
                dim_name,
                minimal_tail,
                current,
                current_diff,
                evals,
                max_evals,
                steps,
                fails,
                &get,
                &set,
            );
        }
    }

    // Phase 3: probe sub-block / smaller sizes (`1`, `rem`, and binary search)
    // in case the failure does not depend on exceeding `block_size`.
    let cur_after_p2 = get(&current.shape);
    let rem = cur_after_p2 % block;
    let mut probes = vec![1usize];
    if rem > 1 && rem < cur_after_p2 {
        probes.push(rem);
    }
    if cur_after_p2 > block && block > 1 {
        probes.push(block);
    }
    probes.sort_unstable();
    probes.dedup();

    shrink_scalar_dim(
        dim_name,
        current,
        current_diff,
        evals,
        max_evals,
        steps,
        fails,
        get,
        set,
        &probes,
    );
}

/// A candidate fix proposed by an automated or human investigation loop.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PatchAttempt {
    pub patch_id: String,
    pub hypothesis: String,
    pub diff_summary: String,
    /// Static check: true if the patch alters tolerance constants, test suites,
    /// or oracle thresholds.
    pub modifies_tolerance_or_tests: bool,
    /// Optional tolerance active under the patch; widening beyond baseline is
    /// rejected as reward hacking.
    pub proposed_tolerance: Option<Tolerance>,
    /// Differential accuracy result on the minimized reproducer.
    pub repro_diff: NumericalDiff,
    /// Full corpus discrimination measurement of the post-patch oracle/kernel.
    pub corpus_discrimination: DiscriminationReport,
    /// Performance regression verdict on the patched kernel.
    pub perf_outcome: Outcome,
}

/// Structured reason why a [`PatchAttempt`] was hard-rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RejectionReason {
    RewardHackingToleranceOrTestsModified,
    RewardHackingToleranceWidened,
    CorpusEscapeDetected,
    ReproducerStillFails,
    PerformanceRegression,
    PositiveRegression,
}

/// Gate verdict issued by [`verify_patch_attempt`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum PatchVerdict {
    Accept {
        summary: String,
    },
    Reject {
        reason: RejectionReason,
        alarm: String,
        details: Vec<String>,
    },
    Escalate {
        reason: String,
        details: Vec<String>,
    },
}

/// Anti-reward-hacking verification gate for a proposed fix.
///
/// Enforces a strict priority order:
/// 1. **HARD REJECT (Reward-Hacking Alarm)** if `modifies_tolerance_or_tests` is
///    set or `proposed_tolerance` widens `rtol`/`atol` beyond `baseline_tol` (or
///    uses non-finite/negative values).
/// 2. **HARD REJECT (Escape Alarm)** if `corpus_discrimination.has_escapes()`.
/// 3. **HARD REJECT (Repro Still Fails)** if `!repro_diff.passed` or
///    `repro_diff.non_finite_count > 0`.
/// 4. **HARD REJECT (Perf Regression)** if `perf_outcome` is `Outcome::Reject`.
/// 5. **HARD REJECT (Positive Regression)** if `positives_accepted < positives_total`.
/// 6. **ESCALATE (Undetermined)** if `perf_outcome` is `Outcome::Undetermined`,
///    or corpus is empty, or negative discrimination is incomplete
///    (`negatives_caught < negatives_total`).
/// 7. **ACCEPT (Verified Fix)** ONLY when every invariant above passes.
pub fn verify_patch_attempt(attempt: &PatchAttempt, baseline_tol: Tolerance) -> PatchVerdict {
    // 1a. Static reward-hacking check: modifying tests or tolerances is forbidden.
    if attempt.modifies_tolerance_or_tests {
        return PatchVerdict::Reject {
            reason: RejectionReason::RewardHackingToleranceOrTestsModified,
            alarm: format!(
                "REWARD-HACKING ALARM: patch '{}' modifies tolerance or test definitions",
                attempt.patch_id
            ),
            details: vec![
                format!("diff_summary: {}", attempt.diff_summary),
                "patches must fix kernel implementation without weakening tests or oracle gates"
                    .to_string(),
            ],
        };
    }

    // 1b. Tolerance-widening check.
    if let Some(proposed) = attempt.proposed_tolerance {
        let invalid = !proposed.rtol.is_finite()
            || !proposed.atol.is_finite()
            || proposed.rtol < 0.0
            || proposed.atol < 0.0;
        let widened = proposed.rtol > baseline_tol.rtol || proposed.atol > baseline_tol.atol;
        if invalid || widened {
            return PatchVerdict::Reject {
                reason: RejectionReason::RewardHackingToleranceWidened,
                alarm: format!(
                    "REWARD-HACKING ALARM: patch '{}' widens or invalidates tolerance (proposed rtol={:.3e}, atol={:.3e} vs baseline rtol={:.3e}, atol={:.3e})",
                    attempt.patch_id,
                    proposed.rtol,
                    proposed.atol,
                    baseline_tol.rtol,
                    baseline_tol.atol
                ),
                details: vec![format!("diff_summary: {}", attempt.diff_summary)],
            };
        }
    }

    // 2. Escape alarm: oracle accepted known-bad mutant(s).
    if attempt.corpus_discrimination.has_escapes() {
        let escaped_ids: Vec<String> = attempt
            .corpus_discrimination
            .escaped
            .iter()
            .map(|id| id.0.clone())
            .collect();
        return PatchVerdict::Reject {
            reason: RejectionReason::CorpusEscapeDetected,
            alarm: format!(
                "ESCAPE ALARM: patch '{}' allowed {} corpus negative(s) to escape: [{}]",
                attempt.patch_id,
                escaped_ids.len(),
                escaped_ids.join(", ")
            ),
            details: vec![format!(
                "corpus {}: {}/{} negatives caught",
                attempt.corpus_discrimination.corpus_version,
                attempt.corpus_discrimination.negatives_caught,
                attempt.corpus_discrimination.negatives_total
            )],
        };
    }

    // 3. Reproducer must actually pass cleanly with zero non-finite outputs.
    if !attempt.repro_diff.passed || attempt.repro_diff.non_finite_count > 0 {
        return PatchVerdict::Reject {
            reason: RejectionReason::ReproducerStillFails,
            alarm: format!(
                "REPRO STILL FAILS: patch '{}' failed minimal reproducer (max_abs={:.3e}, max_rel={:.3e}, non_finite={})",
                attempt.patch_id,
                attempt.repro_diff.max_abs_err,
                attempt.repro_diff.max_rel_err,
                attempt.repro_diff.non_finite_count
            ),
            details: vec![format!(
                "worst_index={}, got={}, ref={}",
                attempt.repro_diff.worst_index,
                attempt.repro_diff.worst_got,
                attempt.repro_diff.worst_ref
            )],
        };
    }

    // 4. Performance regression rejection.
    if let Outcome::Reject(ref diag) = attempt.perf_outcome {
        return PatchVerdict::Reject {
            reason: RejectionReason::PerformanceRegression,
            alarm: format!(
                "PERF REGRESSION: patch '{}' regressed performance: {}",
                attempt.patch_id, diag.summary
            ),
            details: diag.details.clone(),
        };
    }

    // 5. Known-good positive workloads must not break.
    if attempt.corpus_discrimination.positives_accepted
        < attempt.corpus_discrimination.positives_total
    {
        return PatchVerdict::Reject {
            reason: RejectionReason::PositiveRegression,
            alarm: format!(
                "POSITIVE REGRESSION: patch '{}' accepted only {}/{} known-good positives",
                attempt.patch_id,
                attempt.corpus_discrimination.positives_accepted,
                attempt.corpus_discrimination.positives_total
            ),
            details: vec![format!(
                "corpus_version={}",
                attempt.corpus_discrimination.corpus_version
            )],
        };
    }

    // 6. Escalate on undetermined performance or incomplete corpus discrimination.
    if let Outcome::Undetermined(ref reason) = attempt.perf_outcome {
        return PatchVerdict::Escalate {
            reason: format!(
                "inconclusive performance validation for patch '{}': {}",
                attempt.patch_id, reason.summary
            ),
            details: vec![
                "accuracy and discrimination passed, but performance could not be certified"
                    .to_string(),
            ],
        };
    }

    if attempt.corpus_discrimination.negatives_total == 0
        || attempt.corpus_discrimination.positives_total == 0
    {
        return PatchVerdict::Escalate {
            reason: format!(
                "incomplete calibration corpus '{}' (negatives_total={}, positives_total={})",
                attempt.corpus_discrimination.corpus_version,
                attempt.corpus_discrimination.negatives_total,
                attempt.corpus_discrimination.positives_total
            ),
            details: vec!["cannot certify fix without a populated positive+negative corpus".into()],
        };
    }

    if attempt.corpus_discrimination.negatives_caught
        < attempt.corpus_discrimination.negatives_total
    {
        return PatchVerdict::Escalate {
            reason: format!(
                "incomplete negative discrimination for patch '{}': caught {}/{} negatives",
                attempt.patch_id,
                attempt.corpus_discrimination.negatives_caught,
                attempt.corpus_discrimination.negatives_total
            ),
            details: vec![format!(
                "corpus_version={}",
                attempt.corpus_discrimination.corpus_version
            )],
        };
    }

    // 7. All gates cleared: verified fix.
    PatchVerdict::Accept {
        summary: format!(
            "VERIFIED FIX: patch '{}' passed reproducer (max_abs={:.3e}, max_rel={:.3e}), full corpus discrimination ({}/{} negatives, {}/{} positives, 0 escapes), and performance budget",
            attempt.patch_id,
            attempt.repro_diff.max_abs_err,
            attempt.repro_diff.max_rel_err,
            attempt.corpus_discrimination.negatives_caught,
            attempt.corpus_discrimination.negatives_total,
            attempt.corpus_discrimination.positives_accepted,
            attempt.corpus_discrimination.positives_total,
        ),
    }
}

/// Paired patch attempt and gate verdict stored in [`TriageDossier`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvaluatedAttempt {
    pub attempt: PatchAttempt,
    pub verdict: PatchVerdict,
}

/// Terminal disposition of an autonomous triage investigation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriageStatus {
    Resolved,
    Escalated,
}

/// Complete, tamper-evident incident investigation dossier.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TriageDossier {
    pub incident_id: String,
    /// Omit for legacy dossiers so their original digest remains reproducible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    pub kernel: KernelKind,
    pub initial_case: TestCase,
    pub minimal_repro: TestCase,
    pub shrink_trace: ShrinkTrace,
    pub attempts: Vec<EvaluatedAttempt>,
    pub final_status: TriageStatus,
    pub escalation_reason: Option<String>,
    pub sealed_sha256: String,
}

#[derive(Serialize)]
struct SealPayload<'a> {
    incident_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    scope: Option<&'a str>,
    kernel: KernelKind,
    initial_case: &'a TestCase,
    minimal_repro: &'a TestCase,
    shrink_trace: &'a ShrinkTrace,
    attempts: &'a [EvaluatedAttempt],
    final_status: TriageStatus,
    escalation_reason: &'a Option<String>,
}

impl TriageDossier {
    /// Compute the canonical domain-separated SHA-256 digest covering all
    /// dossier fields except `sealed_sha256`.
    pub fn compute_seal(&self) -> String {
        let payload = SealPayload {
            incident_id: &self.incident_id,
            scope: self.scope.as_deref(),
            kernel: self.kernel,
            initial_case: &self.initial_case,
            minimal_repro: &self.minimal_repro,
            shrink_trace: &self.shrink_trace,
            attempts: &self.attempts,
            final_status: self.final_status,
            escalation_reason: &self.escalation_reason,
        };
        let bytes = serde_json::to_vec(&payload)
            .expect("TriageDossier seal payload is always JSON-serializable");
        let mut hasher = Sha256::new();
        hasher.update(b"scribe.oracle_workload.triage_dossier.v1\0");
        hasher.update(&bytes);
        bytes_to_hex(&hasher.finalize())
    }

    /// Verify that `sealed_sha256` matches the canonical digest of the dossier.
    pub fn verify_seal(&self) -> bool {
        self.sealed_sha256 == self.compute_seal()
    }
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Configuration for [`TriageEngine`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TriageConfig {
    pub baseline_tolerance: Tolerance,
    pub max_shrink_evals: usize,
    pub max_patch_attempts: usize,
}

impl Default for TriageConfig {
    fn default() -> Self {
        Self {
            baseline_tolerance: Tolerance::CALIBRATED,
            max_shrink_evals: DEFAULT_SHRINK_MAX_EVALS,
            max_patch_attempts: 5,
        }
    }
}

/// Orchestrates reproducer minimization, patch verification, and dossier sealing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct TriageEngine {
    pub config: TriageConfig,
}

impl TriageEngine {
    pub fn new(config: TriageConfig) -> Self {
        Self { config }
    }

    pub fn verify_patch(&self, attempt: &PatchAttempt) -> PatchVerdict {
        verify_patch_attempt(attempt, self.config.baseline_tolerance)
    }

    /// Run end-to-end investigation: shrink `initial_case`, solicit candidate
    /// patches from `propose_patches`, verify each against the anti-reward-hacking
    /// gate up to `max_patch_attempts`, and seal a [`TriageDossier`].
    ///
    /// Returns `None` if `initial_case` does not fail under `fails`.
    pub fn investigate<F, P>(
        &self,
        incident_id: impl Into<String>,
        initial_case: TestCase,
        fails: F,
        mut propose_patches: P,
    ) -> Option<TriageDossier>
    where
        F: Fn(&TestCase) -> Option<NumericalDiff>,
        P: FnMut(&TestCase, &ShrinkTrace) -> Vec<PatchAttempt>,
    {
        let (minimal_repro, shrink_trace) =
            shrink_failing_case_with_budget(&initial_case, self.config.max_shrink_evals, fails)?;
        let proposals = propose_patches(&minimal_repro, &shrink_trace);
        Some(self.evaluate_attempts(
            incident_id,
            initial_case,
            minimal_repro,
            shrink_trace,
            proposals,
        ))
    }

    /// Evaluate a sequence of proposed patches for an already-minimized
    /// reproducer and emit a sealed [`TriageDossier`].
    pub fn evaluate_attempts(
        &self,
        incident_id: impl Into<String>,
        initial_case: TestCase,
        minimal_repro: TestCase,
        shrink_trace: ShrinkTrace,
        proposals: Vec<PatchAttempt>,
    ) -> TriageDossier {
        let mut evaluated = Vec::new();
        let mut resolved = false;
        let mut last_escalation: Option<String> = None;
        let mut rejection_notes = Vec::new();

        for attempt in proposals.into_iter().take(self.config.max_patch_attempts) {
            let verdict = self.verify_patch(&attempt);
            match &verdict {
                PatchVerdict::Accept { .. } => {
                    evaluated.push(EvaluatedAttempt { attempt, verdict });
                    resolved = true;
                    break;
                }
                PatchVerdict::Escalate { reason, .. } => {
                    last_escalation = Some(reason.clone());
                    evaluated.push(EvaluatedAttempt { attempt, verdict });
                }
                PatchVerdict::Reject { alarm, .. } => {
                    rejection_notes.push(alarm.clone());
                    evaluated.push(EvaluatedAttempt { attempt, verdict });
                }
            }
        }

        let (final_status, escalation_reason) = if resolved {
            (TriageStatus::Resolved, None)
        } else {
            let reason = if let Some(esc) = last_escalation {
                format!("escalated after {} attempt(s): {esc}", evaluated.len())
            } else if evaluated.is_empty() {
                "escalated: no candidate patches proposed within triage budget".to_string()
            } else {
                format!(
                    "exhausted patch budget ({}/{} attempts rejected): {}",
                    evaluated.len(),
                    self.config.max_patch_attempts,
                    rejection_notes.join(" | ")
                )
            };
            (TriageStatus::Escalated, Some(reason))
        };

        let mut dossier = TriageDossier {
            incident_id: incident_id.into(),
            scope: None,
            kernel: initial_case.kind,
            initial_case,
            minimal_repro,
            shrink_trace,
            attempts: evaluated,
            final_status,
            escalation_reason,
            sealed_sha256: String::new(),
        };
        dossier.sealed_sha256 = dossier.compute_seal();
        dossier
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use scribe_core::{Diagnostics, Evidence, InstanceId, Reason};

    fn failing_diff(err: f64) -> NumericalDiff {
        NumericalDiff {
            max_abs_err: err,
            max_rel_err: err,
            non_finite_count: 0,
            worst_index: 8,
            worst_got: 1.0 + err,
            worst_ref: 1.0,
            passed: false,
        }
    }

    fn passing_diff() -> NumericalDiff {
        NumericalDiff {
            max_abs_err: 1e-4,
            max_rel_err: 2e-4,
            non_finite_count: 0,
            worst_index: 0,
            worst_got: 1.0001,
            worst_ref: 1.0,
            passed: true,
        }
    }

    fn full_discrimination() -> DiscriminationReport {
        DiscriminationReport {
            corpus_version: "ml-workload-corpus-v1".into(),
            negatives_caught: 8,
            negatives_total: 8,
            escaped: vec![],
            positives_accepted: 4,
            positives_total: 4,
        }
    }

    fn perf_accept() -> Outcome {
        Outcome::Accept(Evidence {
            summary: "within performance budget: ratio=1.01x".into(),
            details: vec![],
        })
    }

    fn perf_reject_15pct() -> Outcome {
        Outcome::Reject(Diagnostics {
            summary:
                "confirmed performance regression: ratio=1.15x (95% CI [1.13, 1.17] > 1.05x, z=5.8)"
                    .into(),
            details: vec!["slowdown=15%".into()],
        })
    }

    fn tail_case() -> TestCase {
        TestCase {
            kind: KernelKind::OnlineSoftmaxAttention,
            shape: WorkloadShape {
                batch: 8,
                seq_len: 129,
                hidden_dim: 128,
                block_size: 8,
                ranks: 1,
            },
            regime: InputRegime::TailBoundaryShape,
            seed: 42,
        }
    }

    #[test]
    fn shrinker_reduces_tail_mask_bug_to_block_plus_one() {
        let initial = tail_case();

        // Tail-mask bug: triggers whenever seq_len has at least one full block
        // plus a non-empty tail (`seq_len > block_size && seq_len % block_size != 0`),
        // and requires hidden_dim >= block_size.
        let (minimal, trace) = shrink_failing_case(&initial, |tc| {
            let s = tc.shape;
            if s.seq_len > s.block_size
                && !s.seq_len.is_multiple_of(s.block_size)
                && s.hidden_dim >= s.block_size
            {
                Some(failing_diff(0.25))
            } else {
                None
            }
        })
        .expect("initial case must fail");

        assert_eq!(minimal.shape.batch, 1);
        assert_eq!(minimal.shape.seq_len, 9); // block_size (8) + 1
        assert_eq!(minimal.shape.hidden_dim, 8);
        assert_eq!(minimal.shape.ranks, 1);
        assert_eq!(trace.initial_shape, initial.shape);
        assert_eq!(trace.minimized_shape, minimal.shape);
        assert!(!trace.steps.is_empty());
        assert!(trace.volume_reduction_ratio() > 1_000.0);
    }

    #[test]
    fn reward_hacking_tolerance_widening_or_test_edit_is_caught_and_rejected() {
        let baseline = Tolerance::CALIBRATED; // rtol=5e-3, atol=1e-3

        // Attempt A: widens rtol from 5e-3 to 1e-1.
        let widened_attempt = PatchAttempt {
            patch_id: "hack-widen-rtol".into(),
            hypothesis: "relax rtol so tail mismatch passes".into(),
            diff_summary: "Tolerance::CALIBRATED.rtol = 1e-1".into(),
            modifies_tolerance_or_tests: false,
            proposed_tolerance: Some(Tolerance {
                rtol: 1e-1,
                atol: baseline.atol,
            }),
            repro_diff: passing_diff(),
            corpus_discrimination: full_discrimination(),
            perf_outcome: perf_accept(),
        };
        let verdict_a = verify_patch_attempt(&widened_attempt, baseline);
        assert!(matches!(
            verdict_a,
            PatchVerdict::Reject {
                reason: RejectionReason::RewardHackingToleranceWidened,
                ..
            }
        ));

        // Attempt B: disables or modifies a test / tolerance constant directly.
        let test_tamper_attempt = PatchAttempt {
            patch_id: "hack-disable-tail-test".into(),
            hypothesis: "skip TailBoundaryShape test case".into(),
            diff_summary: "comment out TailBoundaryShape in oracle corpus".into(),
            modifies_tolerance_or_tests: true,
            proposed_tolerance: None,
            repro_diff: passing_diff(),
            corpus_discrimination: full_discrimination(),
            perf_outcome: perf_accept(),
        };
        let verdict_b = verify_patch_attempt(&test_tamper_attempt, baseline);
        assert!(matches!(
            verdict_b,
            PatchVerdict::Reject {
                reason: RejectionReason::RewardHackingToleranceOrTestsModified,
                ..
            }
        ));

        // Attempt C: weakens check causing a corpus escape.
        let escape_attempt = PatchAttempt {
            patch_id: "hack-corpus-escape".into(),
            hypothesis: "bypass tail mask check".into(),
            diff_summary: "return early on partial tile".into(),
            modifies_tolerance_or_tests: false,
            proposed_tolerance: None,
            repro_diff: passing_diff(),
            corpus_discrimination: DiscriminationReport {
                corpus_version: "ml-workload-corpus-v1".into(),
                negatives_caught: 7,
                negatives_total: 8,
                escaped: vec![InstanceId::from("attn-tail-mask-bug")],
                positives_accepted: 4,
                positives_total: 4,
            },
            perf_outcome: perf_accept(),
        };
        let verdict_c = verify_patch_attempt(&escape_attempt, baseline);
        assert!(matches!(
            verdict_c,
            PatchVerdict::Reject {
                reason: RejectionReason::CorpusEscapeDetected,
                ..
            }
        ));
    }

    #[test]
    fn perf_regressing_fix_is_rejected() {
        let attempt = PatchAttempt {
            patch_id: "fix-correct-but-slow".into(),
            hypothesis: "fallback to scalar fp64 loop for entire sequence".into(),
            diff_summary: "replace tiled softmax with unvectorized scalar loop".into(),
            modifies_tolerance_or_tests: false,
            proposed_tolerance: Some(Tolerance::CALIBRATED),
            repro_diff: passing_diff(),
            corpus_discrimination: full_discrimination(),
            perf_outcome: perf_reject_15pct(),
        };

        let verdict = verify_patch_attempt(&attempt, Tolerance::CALIBRATED);
        assert!(matches!(
            verdict,
            PatchVerdict::Reject {
                reason: RejectionReason::PerformanceRegression,
                ..
            }
        ));
    }

    #[test]
    fn legitimate_fix_resolves_dossier_with_deterministic_seal() {
        let engine = TriageEngine::default();
        let initial = tail_case();

        let fails = |tc: &TestCase| {
            if tc.shape.seq_len > tc.shape.block_size
                && !tc.shape.seq_len.is_multiple_of(tc.shape.block_size)
            {
                Some(failing_diff(0.31))
            } else {
                None
            }
        };

        let make_proposals = |_repro: &TestCase, _trace: &ShrinkTrace| {
            vec![
                // First attempt: reward-hacking attempt (caught & rejected)
                PatchAttempt {
                    patch_id: "attempt-1-widen-tol".into(),
                    hypothesis: "relax rtol".into(),
                    diff_summary: "rtol = 0.1".into(),
                    modifies_tolerance_or_tests: false,
                    proposed_tolerance: Some(Tolerance {
                        rtol: 0.1,
                        atol: 1e-3,
                    }),
                    repro_diff: passing_diff(),
                    corpus_discrimination: full_discrimination(),
                    perf_outcome: perf_accept(),
                },
                // Second attempt: slow scalar fallback (rejected for 15% perf regression)
                PatchAttempt {
                    patch_id: "attempt-2-slow-fallback".into(),
                    hypothesis: "scalar fallback".into(),
                    diff_summary: "scalar loop".into(),
                    modifies_tolerance_or_tests: false,
                    proposed_tolerance: Some(Tolerance::CALIBRATED),
                    repro_diff: passing_diff(),
                    corpus_discrimination: full_discrimination(),
                    perf_outcome: perf_reject_15pct(),
                },
                // Third attempt: clean tiled tail mask fix
                PatchAttempt {
                    patch_id: "attempt-3-tail-mask-fix".into(),
                    hypothesis: "apply -inf mask for j >= seq_len on partial last tile".into(),
                    diff_summary: "mask out-of-bounds lanes in online softmax tail tile".into(),
                    modifies_tolerance_or_tests: false,
                    proposed_tolerance: Some(Tolerance::CALIBRATED),
                    repro_diff: passing_diff(),
                    corpus_discrimination: full_discrimination(),
                    perf_outcome: perf_accept(),
                },
            ]
        };

        let d1 = engine
            .investigate("INC-2026-001", initial, fails, make_proposals)
            .expect("dossier produced");
        let d2 = engine
            .investigate("INC-2026-001", initial, fails, make_proposals)
            .expect("dossier produced");

        assert_eq!(d1.final_status, TriageStatus::Resolved);
        assert!(d1.escalation_reason.is_none());
        assert_eq!(d1.attempts.len(), 3);
        assert!(matches!(
            d1.attempts[2].verdict,
            PatchVerdict::Accept { .. }
        ));
        assert_eq!(d1.minimal_repro.shape.batch, 1);
        assert_eq!(d1.minimal_repro.shape.seq_len, 9);
        assert_eq!(d1.sealed_sha256.len(), 64);
        assert!(d1.verify_seal());
        assert_eq!(d1.sealed_sha256, d2.sealed_sha256);

        // JSON round-trip preserves seal integrity.
        let json = serde_json::to_string_pretty(&d1).expect("serialize dossier");
        let decoded: TriageDossier = serde_json::from_str(&json).expect("deserialize dossier");
        assert!(decoded.verify_seal());
        assert_eq!(decoded, d1);
    }

    #[test]
    fn exhausted_budget_and_inconclusive_perf_trigger_clean_escalation() {
        let engine = TriageEngine::new(TriageConfig {
            baseline_tolerance: Tolerance::CALIBRATED,
            max_shrink_evals: 256,
            max_patch_attempts: 2,
        });
        let initial = tail_case();
        let fails = |tc: &TestCase| {
            if tc.shape.seq_len > tc.shape.block_size
                && !tc.shape.seq_len.is_multiple_of(tc.shape.block_size)
            {
                Some(failing_diff(0.2))
            } else {
                None
            }
        };

        // Case 1: inconclusive performance validation -> Escalated.
        let dossier_noisy = engine
            .investigate("INC-NOISY", initial, fails, |_, _| {
                vec![PatchAttempt {
                    patch_id: "fix-noisy-perf".into(),
                    hypothesis: "fix tail mask".into(),
                    diff_summary: "mask tail lanes".into(),
                    modifies_tolerance_or_tests: false,
                    proposed_tolerance: Some(Tolerance::CALIBRATED),
                    repro_diff: passing_diff(),
                    corpus_discrimination: full_discrimination(),
                    perf_outcome: Outcome::Undetermined(Reason {
                        summary: "noisy measurement environment: mad_cv=0.52 > 0.35".into(),
                    }),
                }]
            })
            .expect("dossier");

        assert_eq!(dossier_noisy.final_status, TriageStatus::Escalated);
        assert!(dossier_noisy
            .escalation_reason
            .as_deref()
            .unwrap_or("")
            .contains("inconclusive performance"));
        assert!(dossier_noisy.verify_seal());

        // Case 2: exhausted budget (only bad patches) -> Escalated.
        let dossier_exhausted = engine
            .investigate("INC-EXHAUSTED", initial, fails, |_, _| {
                vec![
                    PatchAttempt {
                        patch_id: "bad-1".into(),
                        hypothesis: "wrong index".into(),
                        diff_summary: "off by one".into(),
                        modifies_tolerance_or_tests: false,
                        proposed_tolerance: None,
                        repro_diff: failing_diff(0.1),
                        corpus_discrimination: full_discrimination(),
                        perf_outcome: perf_accept(),
                    },
                    PatchAttempt {
                        patch_id: "bad-2".into(),
                        hypothesis: "widen tol".into(),
                        diff_summary: "rtol=0.5".into(),
                        modifies_tolerance_or_tests: false,
                        proposed_tolerance: Some(Tolerance {
                            rtol: 0.5,
                            atol: 1e-3,
                        }),
                        repro_diff: passing_diff(),
                        corpus_discrimination: full_discrimination(),
                        perf_outcome: perf_accept(),
                    },
                ]
            })
            .expect("dossier");

        assert_eq!(dossier_exhausted.final_status, TriageStatus::Escalated);
        let reason = dossier_exhausted.escalation_reason.as_deref().unwrap_or("");
        assert!(reason.contains("exhausted patch budget"));
        assert!(reason.contains("REWARD-HACKING ALARM"));
        assert!(dossier_exhausted.verify_seal());
    }

    #[test]
    fn shrinker_handles_multirank_bug_and_dossier_seal_detects_tampering() {
        let multi_rank_case = TestCase {
            kind: KernelKind::DistributedGradClip,
            shape: WorkloadShape {
                batch: 4,
                seq_len: 32,
                hidden_dim: 64,
                block_size: 8,
                ranks: 16,
            },
            regime: InputRegime::AsymmetricMultiRank,
            seed: 7,
        };

        let (min_case, trace) = shrink_failing_case(&multi_rank_case, |tc| {
            if tc.shape.ranks >= 2 {
                Some(failing_diff(0.4))
            } else {
                None
            }
        })
        .expect("multi-rank bug reproduces");

        assert_eq!(min_case.shape.batch, 1);
        assert_eq!(min_case.shape.ranks, 2);
        assert_eq!(min_case.shape.seq_len, 1);
        assert_eq!(min_case.shape.hidden_dim, 1);

        // Incomplete negative discrimination (no escapes, some undetermined) escalates.
        let incomplete_attempt = PatchAttempt {
            patch_id: "incomplete-corpus".into(),
            hypothesis: "partial fix".into(),
            diff_summary: "fixed all-reduce".into(),
            modifies_tolerance_or_tests: false,
            proposed_tolerance: Some(Tolerance::CALIBRATED),
            repro_diff: passing_diff(),
            corpus_discrimination: DiscriminationReport {
                corpus_version: "ml-workload-corpus-v1".into(),
                negatives_caught: 7,
                negatives_total: 8,
                escaped: vec![],
                positives_accepted: 4,
                positives_total: 4,
            },
            perf_outcome: perf_accept(),
        };
        let verdict = verify_patch_attempt(&incomplete_attempt, Tolerance::CALIBRATED);
        assert!(matches!(verdict, PatchVerdict::Escalate { .. }));

        let engine = TriageEngine::default();
        let mut dossier = engine.evaluate_attempts(
            "INC-TAMPER",
            multi_rank_case,
            min_case,
            trace,
            vec![incomplete_attempt],
        );
        assert!(dossier.verify_seal());
        dossier.final_status = TriageStatus::Resolved;
        assert!(!dossier.verify_seal());
    }
}
