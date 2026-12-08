//! Non-parametric statistical performance regression oracle backed by
//! `scribe_core::Oracle` and `scribe_core::Corpus`.
//!
//! Uses distribution-free robust statistics (median, MAD-based robust CV,
//! tie-corrected Mann-Whitney U test, and deterministic SplitMix64 bootstrap
//! percentile confidence intervals) so noisy hardware runs yield
//! `Outcome::Undetermined` instead of flaky false alarms.

use std::hint::black_box;
use std::time::Instant;

use scribe_core::{Claim, Corpus, Diagnostics, Evidence, Instance, Oracle, Outcome, Reason};
use serde::{Deserialize, Serialize};

use crate::types::KernelKind;

/// Standard normal 97.5th percentile (one-sided alpha = 0.025 / two-sided alpha = 0.05).
pub const MANN_WHITNEY_Z_THRESHOLD: f64 = 1.96;

/// Consistency factor converting MAD to standard deviation under normality.
const MAD_NORMAL_SCALE: f64 = 1.4826;

/// Collected latency measurements (in nanoseconds) after discarding warmup runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PerfSampleSet {
    pub label: String,
    pub warmup_discarded: usize,
    pub samples_ns: Vec<u64>,
}

impl PerfSampleSet {
    /// Run `f` for `warmup` discarded iterations followed by `iterations` timed samples.
    pub fn measure<F, R>(
        label: impl Into<String>,
        warmup: usize,
        iterations: usize,
        mut f: F,
    ) -> Self
    where
        F: FnMut() -> R,
    {
        for _ in 0..warmup {
            black_box(f());
        }
        let mut samples_ns = Vec::with_capacity(iterations);
        for _ in 0..iterations {
            let t0 = Instant::now();
            black_box(f());
            let elapsed = t0.elapsed().as_nanos().min(u64::MAX as u128) as u64;
            samples_ns.push(elapsed.max(1));
        }
        Self {
            label: label.into(),
            warmup_discarded: warmup,
            samples_ns,
        }
    }

    /// Convert nanosecond samples to `f64`.
    pub fn as_f64(&self) -> Vec<f64> {
        self.samples_ns.iter().map(|&x| x as f64).collect()
    }
}

/// Configuration for [`StatisticalPerfOracle`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PerfConfig {
    /// Maximum allowed slowdown ratio `median(candidate) / median(baseline)` (e.g. `1.05` = 5%).
    pub max_slowdown_ratio: f64,
    /// Minimum sample count required per sample set before issuing a determinate verdict.
    pub min_samples: usize,
    /// Number of deterministic bootstrap resamples for the 95% median-ratio CI.
    pub bootstrap_resamples: usize,
    /// Maximum allowed robust CV (`1.4826 * MAD / median`) before refusing verdict as noisy.
    pub max_cv_for_verdict: f64,
    /// Seed for deterministic SplitMix64 bootstrap resampling.
    pub seed: u64,
}

impl Default for PerfConfig {
    fn default() -> Self {
        Self {
            max_slowdown_ratio: 1.05,
            min_samples: 15,
            bootstrap_resamples: 1_000,
            max_cv_for_verdict: 0.35,
            seed: 0x5EED_CAFE_BEEF_1234,
        }
    }
}

/// Exact sample median over finite values; returns `f64::NAN` if empty or non-finite.
pub fn median(xs: &[f64]) -> f64 {
    if xs.is_empty() || xs.iter().any(|x| !x.is_finite()) {
        return f64::NAN;
    }
    let mut sorted = xs.to_vec();
    sorted.sort_by(f64::total_cmp);
    let n = sorted.len();
    if n % 2 == 1 {
        sorted[n / 2]
    } else {
        0.5 * (sorted[n / 2 - 1] + sorted[n / 2])
    }
}

/// Robust coefficient of variation: `1.4826 * MAD / median`.
///
/// Returns `f64::INFINITY` if the slice is empty, contains non-finite values, or
/// has a non-positive median.
pub fn mad_cv(xs: &[f64]) -> f64 {
    let med = median(xs);
    if !med.is_finite() || med <= 0.0 {
        return f64::INFINITY;
    }
    let abs_devs: Vec<f64> = xs.iter().map(|&x| (x - med).abs()).collect();
    let mad = median(&abs_devs);
    if !mad.is_finite() {
        return f64::INFINITY;
    }
    MAD_NORMAL_SCALE * mad / med
}

/// Exact Mann-Whitney U statistic for `candidate` vs `baseline` and its
/// tie-corrected normal-approximation z-score for a one-sided slowdown test
/// (`H1: candidate > baseline`).
///
/// Positive `z` indicates `candidate` is stochastically slower (larger) than
/// `baseline`.
pub fn mann_whitney_u_z(baseline: &[f64], candidate: &[f64]) -> (f64, f64) {
    let n1 = baseline.len();
    let n2 = candidate.len();
    if n1 == 0
        || n2 == 0
        || baseline.iter().any(|x| !x.is_finite())
        || candidate.iter().any(|x| !x.is_finite())
    {
        return (0.0, 0.0);
    }

    let total = n1 + n2;
    let mut pooled: Vec<(f64, bool)> = Vec::with_capacity(total);
    for &x in baseline {
        pooled.push((x, false));
    }
    for &x in candidate {
        pooled.push((x, true));
    }
    pooled.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut rank_sum_candidate = 0.0f64;
    let mut tie_term = 0.0f64;
    let mut i = 0usize;
    while i < total {
        let mut j = i + 1;
        while j < total && pooled[j].0.total_cmp(&pooled[i].0).is_eq() {
            j += 1;
        }
        let count = j - i;
        // 1-based midrank for positions [i..j).
        let avg_rank = 0.5 * ((i + 1) as f64 + (j as f64));
        for &(_, is_cand) in &pooled[i..j] {
            if is_cand {
                rank_sum_candidate += avg_rank;
            }
        }
        if count > 1 {
            let t = count as f64;
            tie_term += t * t * t - t;
        }
        i = j;
    }

    let n1_f = n1 as f64;
    let n2_f = n2 as f64;
    let total_f = total as f64;

    let u_cand = rank_sum_candidate - (n2_f * (n2_f + 1.0)) * 0.5;
    let mu_u = 0.5 * n1_f * n2_f;

    let denom_ties = total_f * (total_f - 1.0);
    let var_u = if denom_ties > 0.0 {
        (n1_f * n2_f / 12.0) * ((total_f + 1.0) - (tie_term / denom_ties))
    } else {
        0.0
    };

    let z = if var_u > 0.0 {
        (u_cand - mu_u) / var_u.sqrt()
    } else {
        0.0
    };

    (u_cand, z)
}

/// Deterministic SplitMix64 PRNG for reproducible bootstrap resampling.
#[derive(Debug, Clone, Copy)]
struct SplitMix64(u64);

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn gen_index(&mut self, len: usize) -> usize {
        (self.next_u64() as usize) % len
    }
}

fn sorted_percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    if sorted.len() == 1 {
        return sorted[0];
    }
    let clamped = p.clamp(0.0, 1.0);
    let pos = clamped * ((sorted.len() - 1) as f64);
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    if lo == hi {
        sorted[lo]
    } else {
        let frac = pos - (lo as f64);
        sorted[lo] * (1.0 - frac) + sorted[hi] * frac
    }
}

/// Deterministic bootstrap 95% percentile confidence interval for the ratio of
/// medians `median(candidate) / median(baseline)`.
///
/// Returns `(point_ratio, ci_low_95, ci_high_95)`.
pub fn bootstrap_median_ratio_ci(
    baseline: &[f64],
    candidate: &[f64],
    resamples: usize,
    seed: u64,
) -> (f64, f64, f64) {
    let base_med = median(baseline);
    let cand_med = median(candidate);
    if !base_med.is_finite() || !cand_med.is_finite() || base_med <= 0.0 || cand_med <= 0.0 {
        return (f64::NAN, f64::NAN, f64::NAN);
    }
    let point_ratio = cand_med / base_med;

    let n_resamples = resamples.max(1);
    let mut rng = SplitMix64::new(seed);
    let mut b_buf = vec![0.0f64; baseline.len()];
    let mut c_buf = vec![0.0f64; candidate.len()];
    let mut ratios = Vec::with_capacity(n_resamples);

    for _ in 0..n_resamples {
        for slot in &mut b_buf {
            *slot = baseline[rng.gen_index(baseline.len())];
        }
        for slot in &mut c_buf {
            *slot = candidate[rng.gen_index(candidate.len())];
        }
        let m_b = median(&b_buf);
        let m_c = median(&c_buf);
        if m_b > 0.0 && m_c.is_finite() && m_b.is_finite() {
            ratios.push(m_c / m_b);
        }
    }

    if ratios.is_empty() {
        return (point_ratio, f64::NAN, f64::NAN);
    }

    ratios.sort_by(f64::total_cmp);
    let ci_low_95 = sorted_percentile(&ratios, 0.025);
    let ci_high_95 = sorted_percentile(&ratios, 0.975);
    (point_ratio, ci_low_95, ci_high_95)
}

/// Subject evaluated by [`PerfRegressionClaim`]: baseline vs candidate samples.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PerfComparisonSubject {
    pub baseline: PerfSampleSet,
    pub candidate: PerfSampleSet,
}

/// Claim that a candidate kernel does not regress latency beyond a budget.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PerfRegressionClaim {
    pub kernel: KernelKind,
    pub workload_label: String,
    pub max_slowdown_ratio: f64,
}

impl PerfRegressionClaim {
    pub fn new(
        kernel: KernelKind,
        workload_label: impl Into<String>,
        max_slowdown_ratio: f64,
    ) -> Self {
        Self {
            kernel,
            workload_label: workload_label.into(),
            max_slowdown_ratio,
        }
    }
}

impl Claim for PerfRegressionClaim {
    type Subject = PerfComparisonSubject;

    fn kind(&self) -> &'static str {
        "ml-workload-performance"
    }

    fn describe(&self) -> String {
        format!(
            "{} ({}) candidate median latency stays within {:.2}x of baseline",
            self.kernel.as_str(),
            self.workload_label,
            self.max_slowdown_ratio
        )
    }
}

/// Structured statistical summary produced for diagnostics and evidence.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PerfStatsSummary {
    pub baseline_median_ns: f64,
    pub candidate_median_ns: f64,
    pub baseline_mad_cv: f64,
    pub candidate_mad_cv: f64,
    pub point_ratio: f64,
    pub ci_low_95: f64,
    pub ci_high_95: f64,
    pub mann_whitney_u: f64,
    pub mann_whitney_z: f64,
}

/// Distribution-free statistical performance regression oracle.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct StatisticalPerfOracle {
    pub config: PerfConfig,
}

impl StatisticalPerfOracle {
    pub fn new(config: PerfConfig) -> Self {
        Self { config }
    }

    /// Compute full non-parametric statistics for a comparison subject.
    pub fn analyze(&self, subject: &PerfComparisonSubject) -> Option<PerfStatsSummary> {
        let base = subject.baseline.as_f64();
        let cand = subject.candidate.as_f64();
        if base.is_empty() || cand.is_empty() {
            return None;
        }
        let baseline_median_ns = median(&base);
        let candidate_median_ns = median(&cand);
        if !baseline_median_ns.is_finite()
            || !candidate_median_ns.is_finite()
            || baseline_median_ns <= 0.0
            || candidate_median_ns <= 0.0
        {
            return None;
        }
        let baseline_mad_cv = mad_cv(&base);
        let candidate_mad_cv = mad_cv(&cand);
        let (point_ratio, ci_low_95, ci_high_95) = bootstrap_median_ratio_ci(
            &base,
            &cand,
            self.config.bootstrap_resamples,
            self.config.seed,
        );
        let (mann_whitney_u, mann_whitney_z) = mann_whitney_u_z(&base, &cand);
        Some(PerfStatsSummary {
            baseline_median_ns,
            candidate_median_ns,
            baseline_mad_cv,
            candidate_mad_cv,
            point_ratio,
            ci_low_95,
            ci_high_95,
            mann_whitney_u,
            mann_whitney_z,
        })
    }
}

impl Oracle<PerfRegressionClaim> for StatisticalPerfOracle {
    fn adjudicate(&self, claim: &PerfRegressionClaim, subject: &PerfComparisonSubject) -> Outcome {
        let n_base = subject.baseline.samples_ns.len();
        let n_cand = subject.candidate.samples_ns.len();
        if n_base < self.config.min_samples || n_cand < self.config.min_samples {
            return Outcome::Undetermined(Reason {
                summary: format!(
                    "insufficient samples: baseline={n_base}, candidate={n_cand}, required>={}",
                    self.config.min_samples
                ),
            });
        }

        let Some(stats) = self.analyze(subject) else {
            return Outcome::Undetermined(Reason {
                summary: "invalid or non-positive latency samples prevented statistical analysis"
                    .to_string(),
            });
        };

        if !stats.point_ratio.is_finite()
            || !stats.ci_low_95.is_finite()
            || !stats.ci_high_95.is_finite()
        {
            return Outcome::Undetermined(Reason {
                summary: "non-finite bootstrap confidence interval".to_string(),
            });
        }

        if !self.config.max_cv_for_verdict.is_finite() || self.config.max_cv_for_verdict < 0.0 {
            return Outcome::Undetermined(Reason {
                summary: format!(
                    "invalid max_cv_for_verdict configuration: {}",
                    self.config.max_cv_for_verdict
                ),
            });
        }

        if stats.baseline_mad_cv > self.config.max_cv_for_verdict
            || stats.candidate_mad_cv > self.config.max_cv_for_verdict
        {
            return Outcome::Undetermined(Reason {
                summary: format!(
                    "noisy measurement environment: baseline_mad_cv={:.4}, candidate_mad_cv={:.4} exceeds max_cv={:.4}",
                    stats.baseline_mad_cv, stats.candidate_mad_cv, self.config.max_cv_for_verdict
                ),
            });
        }

        let threshold = if claim.max_slowdown_ratio.is_finite() && claim.max_slowdown_ratio > 0.0 {
            claim.max_slowdown_ratio
        } else {
            self.config.max_slowdown_ratio
        };
        if !threshold.is_finite() || threshold <= 0.0 {
            return Outcome::Undetermined(Reason {
                summary: format!("invalid max_slowdown_ratio threshold: {threshold}"),
            });
        }

        let detail_lines = vec![
            format!(
                "baseline_median_ns={:.1} (mad_cv={:.4}, n={n_base})",
                stats.baseline_median_ns, stats.baseline_mad_cv
            ),
            format!(
                "candidate_median_ns={:.1} (mad_cv={:.4}, n={n_cand})",
                stats.candidate_median_ns, stats.candidate_mad_cv
            ),
            format!(
                "median_ratio={:.4} (95% CI [{:.4}, {:.4}], budget<={:.4})",
                stats.point_ratio, stats.ci_low_95, stats.ci_high_95, threshold
            ),
            format!(
                "mann_whitney_u={:.1}, z={:.3} (threshold>{:.2})",
                stats.mann_whitney_u, stats.mann_whitney_z, MANN_WHITNEY_Z_THRESHOLD
            ),
        ];

        if stats.ci_low_95 > threshold && stats.mann_whitney_z > MANN_WHITNEY_Z_THRESHOLD {
            Outcome::Reject(Diagnostics {
                summary: format!(
                    "confirmed performance regression: ratio={:.4}x (95% CI [{:.4}, {:.4}] > {:.4}x, z={:.2})",
                    stats.point_ratio, stats.ci_low_95, stats.ci_high_95, threshold, stats.mann_whitney_z
                ),
                details: detail_lines,
            })
        } else if stats.ci_high_95 <= threshold {
            Outcome::Accept(Evidence {
                summary: format!(
                    "within performance budget: ratio={:.4}x (95% CI [{:.4}, {:.4}] <= {:.4}x, z={:.2})",
                    stats.point_ratio, stats.ci_low_95, stats.ci_high_95, threshold, stats.mann_whitney_z
                ),
                details: detail_lines,
            })
        } else {
            Outcome::Undetermined(Reason {
                summary: format!(
                    "ambiguous performance interval straddling {:.4}x budget: ratio={:.4}x, 95% CI [{:.4}, {:.4}], z={:.2}",
                    threshold, stats.point_ratio, stats.ci_low_95, stats.ci_high_95, stats.mann_whitney_z
                ),
            })
        }
    }
}

/// Deterministic synthetic sample generator for calibration corpora and tests.
fn synth_samples(base_ns: f64, rel_spread: f64, count: usize, seed: u64) -> Vec<u64> {
    let mut rng = SplitMix64::new(seed);
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        // Triangular noise in [-1, 1] via difference of two uniforms.
        let u1 = (rng.next_u64() as f64) / (u64::MAX as f64);
        let u2 = (rng.next_u64() as f64) / (u64::MAX as f64);
        let tri = u1 - u2;
        let val = (base_ns * (1.0 + rel_spread * tri)).round().max(1.0) as u64;
        out.push(val);
    }
    out
}

/// Synthetic calibration corpus verifying that [`StatisticalPerfOracle`]
/// catches true regressions with zero false rejects and refuses noisy runs.
#[derive(Debug, Clone, Copy)]
pub struct PerfCalibrationCorpus {
    pub max_slowdown_ratio: f64,
    pub sample_count: usize,
}

impl Default for PerfCalibrationCorpus {
    fn default() -> Self {
        Self {
            max_slowdown_ratio: 1.05,
            sample_count: 30,
        }
    }
}

impl PerfCalibrationCorpus {
    pub fn new(max_slowdown_ratio: f64, sample_count: usize) -> Self {
        Self {
            max_slowdown_ratio,
            sample_count,
        }
    }

    /// High-jitter hardware noise instance that MUST produce `Outcome::Undetermined`
    /// (neither false accept nor false reject).
    pub fn noisy_jitter_instance(&self) -> Instance<PerfRegressionClaim> {
        let base = synth_samples(100_000.0, 0.02, self.sample_count, 0xA001);
        // Alternating thermal throttling / GC spikes yielding robust MAD CV > 0.50.
        let mut noisy_cand = Vec::with_capacity(self.sample_count);
        for i in 0..self.sample_count {
            if i % 2 == 0 {
                noisy_cand.push(65_000 + (i as u64) * 100);
            } else {
                noisy_cand.push(165_000 + (i as u64) * 100);
            }
        }
        Instance {
            id: "perf-undetermined-noisy-jitter".into(),
            claim: PerfRegressionClaim::new(
                KernelKind::OnlineSoftmaxAttention,
                "noisy-hardware-jitter",
                self.max_slowdown_ratio,
            ),
            subject: PerfComparisonSubject {
                baseline: PerfSampleSet {
                    label: "baseline".into(),
                    warmup_discarded: 5,
                    samples_ns: base,
                },
                candidate: PerfSampleSet {
                    label: "noisy-candidate".into(),
                    warmup_discarded: 5,
                    samples_ns: noisy_cand,
                },
            },
        }
    }

    /// Ambiguous instance whose true ratio sits right on the 5% budget boundary
    /// with moderate spread so its 95% CI straddles `max_slowdown_ratio`.
    pub fn ambiguous_straddle_instance(&self) -> Instance<PerfRegressionClaim> {
        let base = synth_samples(100_000.0, 0.04, self.sample_count, 0xB001);
        let cand = synth_samples(
            100_000.0 * self.max_slowdown_ratio,
            0.04,
            self.sample_count,
            0xB002,
        );
        Instance {
            id: "perf-undetermined-boundary-straddle".into(),
            claim: PerfRegressionClaim::new(
                KernelKind::BlockFp8Gemm,
                "boundary-straddle-5pct",
                self.max_slowdown_ratio,
            ),
            subject: PerfComparisonSubject {
                baseline: PerfSampleSet {
                    label: "baseline".into(),
                    warmup_discarded: 5,
                    samples_ns: base,
                },
                candidate: PerfSampleSet {
                    label: "straddle-candidate".into(),
                    warmup_discarded: 5,
                    samples_ns: cand,
                },
            },
        }
    }
}

impl Corpus<PerfRegressionClaim> for PerfCalibrationCorpus {
    fn negatives(&self) -> Vec<Instance<PerfRegressionClaim>> {
        vec![
            Instance {
                id: "perf-neg-regression-12pct".into(),
                claim: PerfRegressionClaim::new(
                    KernelKind::OnlineSoftmaxAttention,
                    "regression-12pct",
                    self.max_slowdown_ratio,
                ),
                subject: PerfComparisonSubject {
                    baseline: PerfSampleSet {
                        label: "baseline".into(),
                        warmup_discarded: 5,
                        samples_ns: synth_samples(100_000.0, 0.015, self.sample_count, 0x1001),
                    },
                    candidate: PerfSampleSet {
                        label: "regressed-12pct".into(),
                        warmup_discarded: 5,
                        samples_ns: synth_samples(112_000.0, 0.015, self.sample_count, 0x1002),
                    },
                },
            },
            Instance {
                id: "perf-neg-regression-25pct".into(),
                claim: PerfRegressionClaim::new(
                    KernelKind::BlockFp8Gemm,
                    "regression-25pct",
                    self.max_slowdown_ratio,
                ),
                subject: PerfComparisonSubject {
                    baseline: PerfSampleSet {
                        label: "baseline".into(),
                        warmup_discarded: 5,
                        samples_ns: synth_samples(200_000.0, 0.02, self.sample_count, 0x2001),
                    },
                    candidate: PerfSampleSet {
                        label: "regressed-25pct".into(),
                        warmup_discarded: 5,
                        samples_ns: synth_samples(250_000.0, 0.02, self.sample_count, 0x2002),
                    },
                },
            },
        ]
    }

    fn positives(&self) -> Vec<Instance<PerfRegressionClaim>> {
        vec![
            Instance {
                id: "perf-pos-clean-equivalent-opt".into(),
                claim: PerfRegressionClaim::new(
                    KernelKind::RmsNorm,
                    "clean-equivalent-optimization",
                    self.max_slowdown_ratio,
                ),
                subject: PerfComparisonSubject {
                    baseline: PerfSampleSet {
                        label: "baseline".into(),
                        warmup_discarded: 5,
                        samples_ns: synth_samples(100_000.0, 0.015, self.sample_count, 0x3001),
                    },
                    candidate: PerfSampleSet {
                        label: "optimized-5pct-faster".into(),
                        warmup_discarded: 5,
                        samples_ns: synth_samples(95_000.0, 0.015, self.sample_count, 0x3002),
                    },
                },
            },
            Instance {
                id: "perf-pos-within-budget-2pct".into(),
                claim: PerfRegressionClaim::new(
                    KernelKind::DistributedGradClip,
                    "within-budget-2pct-noise",
                    self.max_slowdown_ratio,
                ),
                subject: PerfComparisonSubject {
                    baseline: PerfSampleSet {
                        label: "baseline".into(),
                        warmup_discarded: 5,
                        samples_ns: synth_samples(100_000.0, 0.01, self.sample_count, 0x4001),
                    },
                    candidate: PerfSampleSet {
                        label: "candidate-2pct-overhead".into(),
                        warmup_discarded: 5,
                        samples_ns: synth_samples(102_000.0, 0.01, self.sample_count, 0x4002),
                    },
                },
            },
        ]
    }

    fn version(&self) -> &str {
        "ml-workload-perf-corpus-v1"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use scribe_core::validate;

    #[test]
    fn median_and_mad_cv_exact_values() {
        assert!((median(&[3.0, 1.0, 2.0]) - 2.0).abs() < 1e-12);
        assert!((median(&[10.0, 20.0, 30.0, 40.0]) - 25.0).abs() < 1e-12);
        assert!(median(&[]).is_nan());

        // Constant series -> MAD = 0 -> CV = 0.
        assert!((mad_cv(&[100.0, 100.0, 100.0, 100.0])).abs() < 1e-12);
        // Symmetric spread around 100 with MAD = 10 -> CV = 1.4826 * 10 / 100 = 0.14826.
        let cv = mad_cv(&[90.0, 90.0, 100.0, 110.0, 110.0]);
        assert!((cv - 0.14826).abs() < 1e-6);
        assert!(mad_cv(&[]).is_infinite());
    }

    #[test]
    fn mann_whitney_detects_separation_and_handles_ties() {
        let base = vec![10.0, 11.0, 12.0, 13.0, 14.0, 15.0];
        let slow = vec![20.0, 21.0, 22.0, 23.0, 24.0, 25.0];
        let (u, z) = mann_whitney_u_z(&base, &slow);
        assert!((u - 36.0).abs() < 1e-9);
        assert!(z > 2.8);

        // Identical distributions -> z == 0.
        let (u_eq, z_eq) = mann_whitney_u_z(&base, &base);
        assert!((u_eq - 18.0).abs() < 1e-9);
        assert!(z_eq.abs() < 1e-9);

        // All tied values -> variance 0 -> z == 0 without NaN.
        let all_same = vec![42.0; 10];
        let (_, z_tie) = mann_whitney_u_z(&all_same, &all_same);
        assert!(z_tie.is_finite() && z_tie == 0.0);
    }

    #[test]
    fn bootstrap_ci_is_deterministic_and_tight() {
        let base = synth_samples(100_000.0, 0.01, 30, 11)
            .into_iter()
            .map(|x| x as f64)
            .collect::<Vec<_>>();
        let cand = synth_samples(115_000.0, 0.01, 30, 22)
            .into_iter()
            .map(|x| x as f64)
            .collect::<Vec<_>>();

        let ci1 = bootstrap_median_ratio_ci(&base, &cand, 1_000, 99);
        let ci2 = bootstrap_median_ratio_ci(&base, &cand, 1_000, 99);
        assert_eq!(ci1, ci2);
        assert!(ci1.0 > 1.13 && ci1.0 < 1.17);
        assert!(ci1.1 > 1.10);
        assert!(ci1.2 < 1.20);
        assert!(ci1.1 <= ci1.0 && ci1.0 <= ci1.2);
    }

    #[test]
    fn calibration_corpus_catches_all_regressions_with_zero_false_rejects() {
        let oracle = StatisticalPerfOracle::default();
        let corpus = PerfCalibrationCorpus::default();

        let claim = PerfRegressionClaim::new(KernelKind::RmsNorm, "smoke", 1.05);
        assert_eq!(claim.kind(), "ml-workload-performance");
        assert!(claim.describe().contains("rmsnorm"));

        let report = validate(&oracle, &corpus);
        assert_eq!(report.negatives_caught, 2);
        assert_eq!(report.negatives_total, 2);
        assert!(!report.has_escapes());
        assert_eq!(report.positives_accepted, 2);
        assert_eq!(report.positives_total, 2);

        // Ensure Verdict::new integrates seamlessly with scribe_core::Discrimination.
        let pos = &corpus.positives()[0];
        let outcome = oracle.adjudicate(&pos.claim, &pos.subject);
        let verdict =
            scribe_core::Verdict::new(outcome, scribe_core::Discrimination::Measured(report));
        assert_eq!(verdict.outcome().tag(), "ACCEPT");
        assert!(verdict.to_string().contains("2/2 negatives caught"));
    }

    #[test]
    fn noisy_jitter_and_straddling_ci_yield_undetermined() {
        let oracle = StatisticalPerfOracle::default();
        let corpus = PerfCalibrationCorpus::default();

        let noisy = corpus.noisy_jitter_instance();
        let noisy_outcome = oracle.adjudicate(&noisy.claim, &noisy.subject);
        assert!(
            matches!(noisy_outcome, Outcome::Undetermined(_)),
            "expected Undetermined on noisy hardware jitter, got {noisy_outcome:?}"
        );

        let straddle = corpus.ambiguous_straddle_instance();
        let straddle_outcome = oracle.adjudicate(&straddle.claim, &straddle.subject);
        assert!(
            matches!(straddle_outcome, Outcome::Undetermined(_)),
            "expected Undetermined on boundary-straddling CI, got {straddle_outcome:?}"
        );
    }

    #[test]
    fn insufficient_samples_yields_undetermined() {
        let oracle = StatisticalPerfOracle::default();
        let claim = PerfRegressionClaim::new(KernelKind::RmsNorm, "too-few-samples", 1.05);
        let subject = PerfComparisonSubject {
            baseline: PerfSampleSet {
                label: "b".into(),
                warmup_discarded: 0,
                samples_ns: vec![100; 5],
            },
            candidate: PerfSampleSet {
                label: "c".into(),
                warmup_discarded: 0,
                samples_ns: vec![200; 5],
            },
        };
        let outcome = oracle.adjudicate(&claim, &subject);
        assert!(matches!(outcome, Outcome::Undetermined(_)));
    }

    #[test]
    fn perf_sample_set_measure_collects_samples() {
        let set = PerfSampleSet::measure("trivial-loop", 2, 16, || {
            let mut acc = 0u64;
            for i in 0..64 {
                acc = acc.wrapping_add(i);
            }
            acc
        });
        assert_eq!(set.warmup_discarded, 2);
        assert_eq!(set.samples_ns.len(), 16);
        assert!(set.samples_ns.iter().all(|&ns| ns >= 1));
    }

    #[test]
    fn non_finite_config_fails_closed_as_undetermined() {
        let corpus = PerfCalibrationCorpus::default();
        let pos = &corpus.positives()[0];

        let nan_cv_oracle = StatisticalPerfOracle::new(PerfConfig {
            max_cv_for_verdict: f64::NAN,
            ..PerfConfig::default()
        });
        assert!(matches!(
            nan_cv_oracle.adjudicate(&pos.claim, &pos.subject),
            Outcome::Undetermined(_)
        ));

        let bad_threshold_oracle = StatisticalPerfOracle::new(PerfConfig {
            max_slowdown_ratio: f64::NAN,
            ..PerfConfig::default()
        });
        let bad_claim = PerfRegressionClaim::new(KernelKind::RmsNorm, "nan-budget", f64::NAN);
        assert!(matches!(
            bad_threshold_oracle.adjudicate(&bad_claim, &pos.subject),
            Outcome::Undetermined(_)
        ));
    }
}
