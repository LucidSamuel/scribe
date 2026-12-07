//! Multi-tiered validation scheduler with content-addressed fingerprint caching,
//! discrimination-weighted prioritization, early-stop cancellation, and strict
//! wall-clock budgeting.
//!
//! Designed to maximize useful validation signal per compute-second without
//! ever silently dropping unexecuted checks or turning timeouts into false
//! accepts/rejects.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use scribe_core::{Diagnostics, Evidence, Outcome, Reason};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Execution tier for a validation job.
///
/// Ordered from cheapest/highest-leverage to most expensive so sorting by
/// `(tier, -priority_score)` always drains cheap high-signal checks first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValidationTier {
    /// Content-addressed cache lookup / zero-compute verification.
    Tier0Cache,
    /// Boundary-shape and adversarial numerical differential checks.
    Tier1BoundaryNumerical,
    /// Multi-sample statistical performance regression checks.
    Tier2Performance,
}

impl ValidationTier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tier0Cache => "tier0_cache",
            Self::Tier1BoundaryNumerical => "tier1_boundary_numerical",
            Self::Tier2Performance => "tier2_performance",
        }
    }
}

/// A unit of validation work submitted to [`TieredScheduler`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ValidationJob {
    pub id: String,
    pub fingerprint: String,
    pub tier: ValidationTier,
    /// Historical catch-rate / discrimination power; higher runs first within a tier.
    pub priority_score: f64,
    pub estimated_cost_ms: u64,
}

impl ValidationJob {
    /// Construct a job with a canonical SHA-256 fingerprint derived from its
    /// content-addressed inputs.
    pub fn with_content_fingerprint(
        id: impl Into<String>,
        workload_id: &str,
        kernel_hash: &str,
        config_hash: &str,
        tier: ValidationTier,
        priority_score: f64,
        estimated_cost_ms: u64,
    ) -> Self {
        let fingerprint = compute_job_fingerprint(workload_id, kernel_hash, config_hash, tier);
        Self {
            id: id.into(),
            fingerprint,
            tier,
            priority_score,
            estimated_cost_ms,
        }
    }
}

/// Compute a domain-separated, length-prefixed SHA-256 fingerprint for
/// `(workload_id, kernel_hash, config_hash, tier)`.
pub fn compute_job_fingerprint(
    workload_id: &str,
    kernel_hash: &str,
    config_hash: &str,
    tier: ValidationTier,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"scribe.oracle_workload.job_fingerprint.v1\0");
    for field in [workload_id, kernel_hash, config_hash, tier.as_str()] {
        hasher.update((field.len() as u64).to_le_bytes());
        hasher.update(field.as_bytes());
    }
    let digest = hasher.finalize();
    bytes_to_hex(&digest)
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// A cached determinate verdict stored in [`FingerprintCache`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedVerdict {
    pub fingerprint: String,
    pub outcome: Outcome,
    pub recorded_cost_ms: u64,
}

/// Thread-safe content-addressed cache keyed by job SHA-256 fingerprint.
///
/// Only determinate outcomes (`Accept` / `Reject`) should be persisted by
/// schedulers; transient `Undetermined` outcomes (e.g. timeouts) are never
/// cached during scheduled runs so they cannot poison subsequent runs.
#[derive(Debug, Default)]
pub struct FingerprintCache {
    entries: Mutex<HashMap<String, CachedVerdict>>,
}

impl FingerprintCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Canonical key computation matching [`compute_job_fingerprint`].
    pub fn key(
        workload_id: &str,
        kernel_hash: &str,
        config_hash: &str,
        tier: ValidationTier,
    ) -> String {
        compute_job_fingerprint(workload_id, kernel_hash, config_hash, tier)
    }

    pub fn get(&self, fingerprint: &str) -> Option<CachedVerdict> {
        let guard = self
            .entries
            .lock()
            .expect("fingerprint cache mutex poisoned");
        guard.get(fingerprint).cloned()
    }

    pub fn insert(&self, fingerprint: String, outcome: Outcome, recorded_cost_ms: u64) {
        let mut guard = self
            .entries
            .lock()
            .expect("fingerprint cache mutex poisoned");
        guard.insert(
            fingerprint.clone(),
            CachedVerdict {
                fingerprint,
                outcome,
                recorded_cost_ms,
            },
        );
    }

    pub fn len(&self) -> usize {
        self.entries
            .lock()
            .expect("fingerprint cache mutex poisoned")
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn clear(&self) {
        self.entries
            .lock()
            .expect("fingerprint cache mutex poisoned")
            .clear();
    }

    /// Serialize cache entries in deterministic key order as pretty JSON.
    pub fn to_json_pretty(&self) -> Result<String, serde_json::Error> {
        let guard = self
            .entries
            .lock()
            .expect("fingerprint cache mutex poisoned");
        let ordered: BTreeMap<&String, &CachedVerdict> = guard.iter().collect();
        serde_json::to_string_pretty(&ordered)
    }

    /// Deserialize cache entries from JSON.
    pub fn from_json(json: &str) -> Result<Self, serde_json::Error> {
        let map: HashMap<String, CachedVerdict> = serde_json::from_str(json)?;
        Ok(Self {
            entries: Mutex::new(map),
        })
    }

    /// Persist cache contents to disk as JSON.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let json = self
            .to_json_pretty()
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        std::fs::write(path, json)
    }

    /// Load cache contents from disk.
    pub fn load(path: &Path) -> std::io::Result<Self> {
        let raw = std::fs::read_to_string(path)?;
        Self::from_json(&raw).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    }
}

/// Configuration for [`TieredScheduler`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchedulerConfig {
    pub workers: usize,
    pub max_wall_ms: u64,
    pub early_stop_on_reject: bool,
    pub prioritize_by_discrimination: bool,
    pub enable_cache: bool,
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        Self::optimized(4, 30_000)
    }
}

impl SchedulerConfig {
    /// Unoptimized baseline: no cache, input order, no early-stop cancellation.
    pub fn brute_force(workers: usize, max_wall_ms: u64) -> Self {
        Self {
            workers: workers.max(1),
            max_wall_ms,
            early_stop_on_reject: false,
            prioritize_by_discrimination: false,
            enable_cache: false,
        }
    }

    /// Full frontier-training configuration: cached, discrimination-prioritized,
    /// and early-stopping on rejection.
    pub fn optimized(workers: usize, max_wall_ms: u64) -> Self {
        Self {
            workers: workers.max(1),
            max_wall_ms,
            early_stop_on_reject: true,
            prioritize_by_discrimination: true,
            enable_cache: true,
        }
    }
}

/// How an individual [`ValidationJob`] was resolved by [`TieredScheduler`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobExecutionStatus {
    Executed,
    CacheHit,
    CancelledEarlyStop,
    TimedOut,
}

/// Per-job outcome and accounting recorded in [`ScheduleReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobResult {
    pub job_id: String,
    pub fingerprint: String,
    pub tier: ValidationTier,
    pub queue_rank: usize,
    pub status: JobExecutionStatus,
    pub outcome: Outcome,
    pub actual_cost_ms: u64,
    pub saved_cost_ms: u64,
}

/// Aggregate scheduling, efficiency, and verdict report.
///
/// `results` is always deterministically ordered to match the input `jobs`
/// slice, regardless of worker count or thread interleaving.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScheduleReport {
    pub results: Vec<JobResult>,
    pub total_jobs: usize,
    pub executed_jobs: usize,
    pub cache_hits: usize,
    pub cancelled_jobs: usize,
    pub timed_out_jobs: usize,
    pub accepted_jobs: usize,
    pub rejected_jobs: usize,
    pub undetermined_jobs: usize,
    pub total_compute_ms: u64,
    pub saved_compute_ms: u64,
    pub wall_elapsed_ms: u64,
    pub time_to_first_failure_ms: Option<u64>,
    pub first_failure_job_id: Option<String>,
    /// Resolved validation jobs (accepted + rejected + early-stop cancelled,
    /// excluding timed-out jobs) per compute-second (`max(total_compute_ms, 1) / 1000`).
    pub signal_per_compute_sec: f64,
    pub overall_outcome: Outcome,
}

/// Bounded multi-threaded tiered validation scheduler.
pub struct TieredScheduler<'a> {
    config: SchedulerConfig,
    cache: Option<&'a FingerprintCache>,
}

impl<'a> TieredScheduler<'a> {
    pub fn new(config: SchedulerConfig, cache: Option<&'a FingerprintCache>) -> Self {
        Self { config, cache }
    }

    pub fn config(&self) -> &SchedulerConfig {
        &self.config
    }

    /// Execute `jobs` across a bounded `std::thread::scope` worker pool.
    ///
    /// `executor` returns `(Outcome, actual_cost_ms)` for each executed job.
    pub fn run<F>(&self, jobs: Vec<ValidationJob>, executor: F) -> ScheduleReport
    where
        F: Fn(&ValidationJob) -> (Outcome, u64) + Send + Sync,
    {
        let start = Instant::now();
        let total_jobs = jobs.len();

        if total_jobs == 0 {
            return ScheduleReport {
                results: Vec::new(),
                total_jobs: 0,
                executed_jobs: 0,
                cache_hits: 0,
                cancelled_jobs: 0,
                timed_out_jobs: 0,
                accepted_jobs: 0,
                rejected_jobs: 0,
                undetermined_jobs: 0,
                total_compute_ms: 0,
                saved_compute_ms: 0,
                wall_elapsed_ms: start.elapsed().as_millis() as u64,
                time_to_first_failure_ms: None,
                first_failure_job_id: None,
                signal_per_compute_sec: 0.0,
                overall_outcome: Outcome::Undetermined(Reason {
                    summary: "no validation jobs scheduled".to_string(),
                }),
            };
        }

        let mut indexed: Vec<(usize, ValidationJob)> = jobs.into_iter().enumerate().collect();
        if self.config.prioritize_by_discrimination {
            indexed.sort_by(|(idx_a, a), (idx_b, b)| {
                let score_a = sanitize_priority(a.priority_score);
                let score_b = sanitize_priority(b.priority_score);
                a.tier
                    .cmp(&b.tier)
                    .then_with(|| score_b.total_cmp(&score_a))
                    .then_with(|| idx_a.cmp(idx_b))
            });
        }

        let queue: Vec<(usize, usize, ValidationJob)> = indexed
            .into_iter()
            .enumerate()
            .map(|(queue_rank, (orig_idx, job))| (queue_rank, orig_idx, job))
            .collect();

        let next_idx = AtomicUsize::new(0);
        let cancel_flag = AtomicBool::new(false);
        let first_failure_ms = AtomicU64::new(u64::MAX);
        let first_failure_rank = AtomicUsize::new(usize::MAX);
        let first_failure_id: Mutex<Option<(u64, usize, String)>> = Mutex::new(None);

        let slots: Vec<Mutex<Option<JobResult>>> =
            (0..total_jobs).map(|_| Mutex::new(None)).collect();

        let worker_count = self.config.workers.max(1).min(total_jobs);
        let max_wall = Duration::from_millis(self.config.max_wall_ms);
        let use_cache = self.config.enable_cache && self.cache.is_some();

        std::thread::scope(|scope| {
            for _ in 0..worker_count {
                scope.spawn(|| {
                    let mut worker_clock_ms: u64 = 0;

                    loop {
                        let q_pos = next_idx.fetch_add(1, Ordering::AcqRel);
                        if q_pos >= queue.len() {
                            break;
                        }

                        let (queue_rank, orig_idx, ref job) = queue[q_pos];

                        // 1. Check early-stop cancellation first so queued lower-priority
                        //    jobs stop immediately once a failure is confirmed.
                        if self.config.early_stop_on_reject && cancel_flag.load(Ordering::Acquire) {
                            let res = JobResult {
                                job_id: job.id.clone(),
                                fingerprint: job.fingerprint.clone(),
                                tier: job.tier,
                                queue_rank,
                                status: JobExecutionStatus::CancelledEarlyStop,
                                outcome: Outcome::Undetermined(Reason {
                                    summary: format!(
                                        "cancelled by early-stop after earlier rejection (job {})",
                                        job.id
                                    ),
                                }),
                                actual_cost_ms: 0,
                                saved_cost_ms: job.estimated_cost_ms,
                            };
                            *slots[orig_idx].lock().expect("result slot mutex poisoned") =
                                Some(res);
                            continue;
                        }

                        // 2. Check wall-clock deadline before executing any work.
                        //    Unexecuted jobs are explicitly marked Undetermined.
                        if start.elapsed() >= max_wall {
                            let res = JobResult {
                                job_id: job.id.clone(),
                                fingerprint: job.fingerprint.clone(),
                                tier: job.tier,
                                queue_rank,
                                status: JobExecutionStatus::TimedOut,
                                outcome: Outcome::Undetermined(Reason {
                                    summary: format!(
                                        "wall-clock deadline of {}ms exceeded before executing job {}",
                                        self.config.max_wall_ms, job.id
                                    ),
                                }),
                                actual_cost_ms: 0,
                                saved_cost_ms: 0,
                            };
                            *slots[orig_idx].lock().expect("result slot mutex poisoned") =
                                Some(res);
                            continue;
                        }

                        // 3. Check content-addressed fingerprint cache.
                        if use_cache {
                            if let Some(cached) =
                                self.cache.and_then(|c| c.get(&job.fingerprint))
                            {
                                let saved = if cached.recorded_cost_ms > 0 {
                                    cached.recorded_cost_ms
                                } else {
                                    job.estimated_cost_ms
                                };
                                if matches!(cached.outcome, Outcome::Reject(_)) {
                                    let observed_ms =
                                        worker_clock_ms.max(start.elapsed().as_millis() as u64);
                                    record_first_failure(
                                        &first_failure_ms,
                                        &first_failure_rank,
                                        &first_failure_id,
                                        observed_ms,
                                        queue_rank,
                                        &job.id,
                                    );
                                    if self.config.early_stop_on_reject {
                                        cancel_flag.store(true, Ordering::Release);
                                    }
                                }
                                let res = JobResult {
                                    job_id: job.id.clone(),
                                    fingerprint: job.fingerprint.clone(),
                                    tier: job.tier,
                                    queue_rank,
                                    status: JobExecutionStatus::CacheHit,
                                    outcome: cached.outcome,
                                    actual_cost_ms: 0,
                                    saved_cost_ms: saved,
                                };
                                *slots[orig_idx].lock().expect("result slot mutex poisoned") =
                                    Some(res);
                                continue;
                            }
                        }

                        // 4. Execute the validation job.
                        let (outcome, cost_ms) = executor(job);
                        worker_clock_ms = worker_clock_ms.saturating_add(cost_ms);

                        // Persist only determinate verdicts to avoid poisoning cache with timeouts.
                        if use_cache
                            && matches!(outcome, Outcome::Accept(_) | Outcome::Reject(_))
                        {
                            if let Some(cache) = self.cache {
                                cache.insert(job.fingerprint.clone(), outcome.clone(), cost_ms);
                            }
                        }

                        if matches!(outcome, Outcome::Reject(_)) {
                            let observed_ms =
                                worker_clock_ms.max(start.elapsed().as_millis() as u64);
                            record_first_failure(
                                &first_failure_ms,
                                &first_failure_rank,
                                &first_failure_id,
                                observed_ms,
                                queue_rank,
                                &job.id,
                            );
                            if self.config.early_stop_on_reject {
                                cancel_flag.store(true, Ordering::Release);
                            }
                        }

                        let res = JobResult {
                            job_id: job.id.clone(),
                            fingerprint: job.fingerprint.clone(),
                            tier: job.tier,
                            queue_rank,
                            status: JobExecutionStatus::Executed,
                            outcome,
                            actual_cost_ms: cost_ms,
                            saved_cost_ms: 0,
                        };
                        *slots[orig_idx].lock().expect("result slot mutex poisoned") = Some(res);
                    }
                });
            }
        });

        let wall_elapsed_ms = start.elapsed().as_millis() as u64;
        let results: Vec<JobResult> = slots
            .into_iter()
            .map(|slot| {
                slot.into_inner()
                    .expect("result slot mutex poisoned")
                    .expect("every scheduled job must produce a JobResult")
            })
            .collect();

        build_report(
            results,
            wall_elapsed_ms,
            first_failure_id
                .into_inner()
                .expect("first failure mutex poisoned"),
        )
    }
}

fn sanitize_priority(score: f64) -> f64 {
    if score.is_nan() {
        f64::NEG_INFINITY
    } else {
        score
    }
}

fn record_first_failure(
    first_failure_ms: &AtomicU64,
    first_failure_rank: &AtomicUsize,
    first_failure_id: &Mutex<Option<(u64, usize, String)>>,
    observed_ms: u64,
    queue_rank: usize,
    job_id: &str,
) {
    let mut guard = first_failure_id
        .lock()
        .expect("first failure mutex poisoned");
    let should_replace = match &*guard {
        None => true,
        Some((best_ms, best_rank, _)) => (observed_ms, queue_rank) < (*best_ms, *best_rank),
    };
    if should_replace {
        *guard = Some((observed_ms, queue_rank, job_id.to_string()));
        first_failure_ms.store(observed_ms, Ordering::Release);
        first_failure_rank.store(queue_rank, Ordering::Release);
    }
}

fn build_report(
    results: Vec<JobResult>,
    wall_elapsed_ms: u64,
    first_failure: Option<(u64, usize, String)>,
) -> ScheduleReport {
    let total_jobs = results.len();
    let mut executed_jobs = 0usize;
    let mut cache_hits = 0usize;
    let mut cancelled_jobs = 0usize;
    let mut timed_out_jobs = 0usize;
    let mut accepted_jobs = 0usize;
    let mut rejected_jobs = 0usize;
    let mut undetermined_jobs = 0usize;
    let mut total_compute_ms = 0u64;
    let mut saved_compute_ms = 0u64;

    let mut reject_details = Vec::new();
    let mut undetermined_details = Vec::new();

    for r in &results {
        match r.status {
            JobExecutionStatus::Executed => executed_jobs += 1,
            JobExecutionStatus::CacheHit => cache_hits += 1,
            JobExecutionStatus::CancelledEarlyStop => cancelled_jobs += 1,
            JobExecutionStatus::TimedOut => timed_out_jobs += 1,
        }
        match &r.outcome {
            Outcome::Accept(_) => accepted_jobs += 1,
            Outcome::Reject(d) => {
                rejected_jobs += 1;
                reject_details.push(format!("{}: {}", r.job_id, d.summary));
            }
            Outcome::Undetermined(reason) => {
                undetermined_jobs += 1;
                if r.status != JobExecutionStatus::CancelledEarlyStop {
                    undetermined_details.push(format!("{}: {}", r.job_id, reason.summary));
                }
            }
        }
        total_compute_ms = total_compute_ms.saturating_add(r.actual_cost_ms);
        saved_compute_ms = saved_compute_ms.saturating_add(r.saved_cost_ms);
    }

    let (time_to_first_failure_ms, first_failure_job_id) = match first_failure {
        Some((ms, _, id)) => (Some(ms), Some(id)),
        None => (None, None),
    };

    // Timed-out jobs contribute zero validation signal; executed/cached verdicts
    // and early-stop short-circuited jobs after a confirmed rejection represent
    // resolved workload checks.
    let resolved_jobs = accepted_jobs + rejected_jobs + cancelled_jobs;
    let effective_compute_sec = (total_compute_ms.max(1) as f64) / 1000.0;
    let signal_per_compute_sec = (resolved_jobs as f64) / effective_compute_sec;

    let overall_outcome = if rejected_jobs > 0 {
        Outcome::Reject(Diagnostics {
            summary: format!(
                "{rejected_jobs}/{total_jobs} validation jobs rejected (first: {})",
                first_failure_job_id.as_deref().unwrap_or("unknown")
            ),
            details: reject_details,
        })
    } else if undetermined_jobs > 0 {
        Outcome::Undetermined(Reason {
            summary: format!(
                "{undetermined_jobs}/{total_jobs} validation jobs undetermined ({timed_out_jobs} timed out): {}",
                undetermined_details.join("; ")
            ),
        })
    } else {
        Outcome::Accept(Evidence {
            summary: format!(
                "all {accepted_jobs}/{total_jobs} validation jobs accepted ({cache_hits} cache hits, {total_compute_ms}ms compute)"
            ),
            details: vec![format!(
                "saved_compute_ms={saved_compute_ms}, signal_per_compute_sec={signal_per_compute_sec:.2}"
            )],
        })
    };

    ScheduleReport {
        results,
        total_jobs,
        executed_jobs,
        cache_hits,
        cancelled_jobs,
        timed_out_jobs,
        accepted_jobs,
        rejected_jobs,
        undetermined_jobs,
        total_compute_ms,
        saved_compute_ms,
        wall_elapsed_ms,
        time_to_first_failure_ms,
        first_failure_job_id,
        signal_per_compute_sec,
        overall_outcome,
    }
}

/// Side-by-side efficiency comparison between brute-force and optimized
/// validation scheduling.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScheduleEfficiencyComparison {
    pub brute_force: ScheduleReport,
    pub optimized: ScheduleReport,
    pub compute_saved_ms: u64,
    pub compute_saved_pct: f64,
    pub time_to_first_failure_ms: Option<u64>,
    pub brute_force_time_to_first_failure_ms: Option<u64>,
    pub time_to_first_failure_speedup: Option<f64>,
    pub brute_force_signal_per_compute_sec: f64,
    pub signal_per_compute_sec: f64,
    pub signal_efficiency_gain: f64,
}

impl ScheduleEfficiencyComparison {
    /// Run both a brute-force scheduler and an optimized scheduler on the same
    /// jobs and compare compute savings, time-to-first-failure, and signal/sec.
    pub fn compare<F>(
        jobs: &[ValidationJob],
        workers: usize,
        max_wall_ms: u64,
        cache: Option<&FingerprintCache>,
        executor: F,
    ) -> Self
    where
        F: Fn(&ValidationJob) -> (Outcome, u64) + Send + Sync,
    {
        let bf_scheduler =
            TieredScheduler::new(SchedulerConfig::brute_force(workers, max_wall_ms), None);
        let opt_scheduler =
            TieredScheduler::new(SchedulerConfig::optimized(workers, max_wall_ms), cache);

        let brute_force = bf_scheduler.run(jobs.to_vec(), &executor);
        let optimized = opt_scheduler.run(jobs.to_vec(), &executor);
        Self::from_reports(brute_force, optimized)
    }

    pub fn from_reports(brute_force: ScheduleReport, optimized: ScheduleReport) -> Self {
        let compute_saved_ms = brute_force
            .total_compute_ms
            .saturating_sub(optimized.total_compute_ms);
        let compute_saved_pct = if brute_force.total_compute_ms > 0 {
            (compute_saved_ms as f64) * 100.0 / (brute_force.total_compute_ms as f64)
        } else {
            0.0
        };

        let time_to_first_failure_speedup = match (
            brute_force.time_to_first_failure_ms,
            optimized.time_to_first_failure_ms,
        ) {
            (Some(bf), Some(opt)) if opt > 0 => Some((bf as f64) / (opt as f64)),
            (Some(bf), Some(0)) if bf > 0 => Some(bf as f64),
            _ => None,
        };

        let signal_efficiency_gain = if brute_force.signal_per_compute_sec > 0.0 {
            optimized.signal_per_compute_sec / brute_force.signal_per_compute_sec
        } else {
            1.0
        };

        Self {
            brute_force_time_to_first_failure_ms: brute_force.time_to_first_failure_ms,
            time_to_first_failure_ms: optimized.time_to_first_failure_ms,
            brute_force_signal_per_compute_sec: brute_force.signal_per_compute_sec,
            signal_per_compute_sec: optimized.signal_per_compute_sec,
            compute_saved_ms,
            compute_saved_pct,
            time_to_first_failure_speedup,
            signal_efficiency_gain,
            brute_force,
            optimized,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn accept(msg: &str) -> Outcome {
        Outcome::Accept(Evidence {
            summary: msg.to_string(),
            details: vec![],
        })
    }

    fn reject(msg: &str) -> Outcome {
        Outcome::Reject(Diagnostics {
            summary: msg.to_string(),
            details: vec![],
        })
    }

    fn make_job(id: &str, tier: ValidationTier, priority: f64, cost_ms: u64) -> ValidationJob {
        ValidationJob::with_content_fingerprint(
            id,
            &format!("workload-{id}"),
            "kernel-sha-v1",
            "cfg-sha-v1",
            tier,
            priority,
            cost_ms,
        )
    }

    #[test]
    fn fingerprint_is_deterministic_and_domain_separated() {
        let fp1 = compute_job_fingerprint("w1", "k1", "c1", ValidationTier::Tier1BoundaryNumerical);
        let fp2 = compute_job_fingerprint("w1", "k1", "c1", ValidationTier::Tier1BoundaryNumerical);
        let fp_tier = compute_job_fingerprint("w1", "k1", "c1", ValidationTier::Tier2Performance);
        // Length-prefixing prevents concatenation collision ("w1"+"k1" vs "w"+"1k1").
        let fp_split =
            compute_job_fingerprint("w", "1k1", "c1", ValidationTier::Tier1BoundaryNumerical);

        assert_eq!(fp1, fp2);
        assert_eq!(fp1.len(), 64);
        assert_ne!(fp1, fp_tier);
        assert_ne!(fp1, fp_split);
    }

    #[test]
    fn cache_hit_skips_reexecution_and_persists_via_json() {
        let cache = FingerprintCache::new();
        let jobs = vec![
            make_job("j1", ValidationTier::Tier1BoundaryNumerical, 0.9, 120),
            make_job("j2", ValidationTier::Tier2Performance, 0.5, 400),
        ];

        let exec_count = AtomicUsize::new(0);
        let scheduler = TieredScheduler::new(SchedulerConfig::optimized(2, 5_000), Some(&cache));

        let first = scheduler.run(jobs.clone(), |job| {
            exec_count.fetch_add(1, Ordering::SeqCst);
            (accept("ok"), job.estimated_cost_ms)
        });
        assert_eq!(first.executed_jobs, 2);
        assert_eq!(first.cache_hits, 0);
        assert_eq!(first.total_compute_ms, 520);
        assert_eq!(exec_count.load(Ordering::SeqCst), 2);
        assert_eq!(cache.len(), 2);

        // Round-trip through JSON persistence.
        let json = cache.to_json_pretty().expect("serialize cache");
        let reloaded = FingerprintCache::from_json(&json).expect("deserialize cache");
        let scheduler2 =
            TieredScheduler::new(SchedulerConfig::optimized(2, 5_000), Some(&reloaded));

        let second = scheduler2.run(jobs, |job| {
            exec_count.fetch_add(1, Ordering::SeqCst);
            (accept("ok"), job.estimated_cost_ms)
        });
        assert_eq!(second.executed_jobs, 0);
        assert_eq!(second.cache_hits, 2);
        assert_eq!(second.total_compute_ms, 0);
        assert_eq!(second.saved_compute_ms, 520);
        assert_eq!(exec_count.load(Ordering::SeqCst), 2); // zero re-executions
        assert!(matches!(second.overall_outcome, Outcome::Accept(_)));
    }

    #[test]
    fn priority_ordering_catches_failure_earlier_than_reverse_order() {
        // Low-priority expensive jobs appear first in input order; the high-signal
        // failing boundary check appears last in input order.
        let jobs = vec![
            make_job("slow-perf-1", ValidationTier::Tier2Performance, 0.10, 500),
            make_job("slow-perf-2", ValidationTier::Tier2Performance, 0.15, 500),
            make_job(
                "low-signal-num",
                ValidationTier::Tier1BoundaryNumerical,
                0.20,
                100,
            ),
            make_job(
                "high-signal-tail-bug",
                ValidationTier::Tier1BoundaryNumerical,
                0.98,
                50,
            ),
        ];

        let comparison = ScheduleEfficiencyComparison::compare(&jobs, 1, 10_000, None, |job| {
            if job.id == "high-signal-tail-bug" {
                (reject("tail boundary mismatch"), job.estimated_cost_ms)
            } else {
                (accept("passed"), job.estimated_cost_ms)
            }
        });

        assert_eq!(comparison.brute_force.total_compute_ms, 1_150);
        assert_eq!(comparison.brute_force.time_to_first_failure_ms, Some(1_150));

        assert_eq!(comparison.optimized.executed_jobs, 1);
        assert_eq!(comparison.optimized.cancelled_jobs, 3);
        assert_eq!(comparison.optimized.total_compute_ms, 50);
        assert_eq!(comparison.optimized.saved_compute_ms, 1_100);
        assert_eq!(comparison.optimized.time_to_first_failure_ms, Some(50));
        assert_eq!(
            comparison.optimized.first_failure_job_id.as_deref(),
            Some("high-signal-tail-bug")
        );
        assert!(comparison.compute_saved_pct > 95.0);
        assert!(comparison.signal_per_compute_sec > comparison.brute_force_signal_per_compute_sec);
    }

    #[test]
    fn early_stop_cancels_remaining_jobs_cleanly() {
        let jobs = vec![
            make_job("j-fail", ValidationTier::Tier1BoundaryNumerical, 1.0, 20),
            make_job("j-skip-1", ValidationTier::Tier1BoundaryNumerical, 0.5, 200),
            make_job("j-skip-2", ValidationTier::Tier2Performance, 0.2, 600),
        ];

        let executed = AtomicUsize::new(0);
        let scheduler = TieredScheduler::new(SchedulerConfig::optimized(1, 5_000), None);
        let report = scheduler.run(jobs, |job| {
            executed.fetch_add(1, Ordering::SeqCst);
            if job.id == "j-fail" {
                (reject("boom"), job.estimated_cost_ms)
            } else {
                (accept("ok"), job.estimated_cost_ms)
            }
        });

        assert_eq!(executed.load(Ordering::SeqCst), 1);
        assert_eq!(report.executed_jobs, 1);
        assert_eq!(report.cancelled_jobs, 2);
        assert_eq!(report.saved_compute_ms, 800);
        assert!(matches!(report.overall_outcome, Outcome::Reject(_)));
        assert_eq!(
            report.results[1].status,
            JobExecutionStatus::CancelledEarlyStop
        );
        assert_eq!(
            report.results[2].status,
            JobExecutionStatus::CancelledEarlyStop
        );
        assert!(matches!(
            report.results[1].outcome,
            Outcome::Undetermined(_)
        ));
    }

    #[test]
    fn wall_clock_timeout_yields_undetermined_never_accept_or_reject() {
        let jobs = vec![
            make_job("j1", ValidationTier::Tier1BoundaryNumerical, 1.0, 30),
            make_job("j2", ValidationTier::Tier1BoundaryNumerical, 0.8, 30),
            make_job("j3", ValidationTier::Tier2Performance, 0.5, 30),
        ];

        let cache = FingerprintCache::new();
        let scheduler = TieredScheduler::new(
            SchedulerConfig {
                workers: 1,
                max_wall_ms: 15,
                early_stop_on_reject: true,
                prioritize_by_discrimination: true,
                enable_cache: true,
            },
            Some(&cache),
        );

        let report = scheduler.run(jobs, |job| {
            std::thread::sleep(Duration::from_millis(25));
            (accept("slow pass"), job.estimated_cost_ms)
        });

        assert_eq!(report.executed_jobs, 1);
        assert_eq!(report.timed_out_jobs, 2);
        assert!(matches!(report.overall_outcome, Outcome::Undetermined(_)));
        assert_eq!(report.results[1].status, JobExecutionStatus::TimedOut);
        assert_eq!(report.results[2].status, JobExecutionStatus::TimedOut);
        assert!(matches!(
            report.results[1].outcome,
            Outcome::Undetermined(_)
        ));
        assert!(matches!(
            report.results[2].outcome,
            Outcome::Undetermined(_)
        ));
        // Timed-out jobs must NOT poison the fingerprint cache.
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn multithreaded_execution_produces_deterministic_report_ordering() {
        let jobs: Vec<ValidationJob> = (0..16)
            .map(|i| {
                let tier = if i % 2 == 0 {
                    ValidationTier::Tier1BoundaryNumerical
                } else {
                    ValidationTier::Tier2Performance
                };
                make_job(
                    &format!("job-{i:02}"),
                    tier,
                    (16 - i) as f64 / 16.0,
                    10 + (i as u64 % 5) * 5,
                )
            })
            .collect();

        let cfg_single = SchedulerConfig {
            workers: 1,
            max_wall_ms: 10_000,
            early_stop_on_reject: false,
            prioritize_by_discrimination: true,
            enable_cache: false,
        };
        let cfg_multi = SchedulerConfig {
            workers: 4,
            ..cfg_single.clone()
        };

        let exec = |job: &ValidationJob| -> (Outcome, u64) {
            if job.id == "job-07" {
                (reject("planted defect"), job.estimated_cost_ms)
            } else {
                (accept("ok"), job.estimated_cost_ms)
            }
        };

        let single = TieredScheduler::new(cfg_single, None).run(jobs.clone(), exec);
        let multi = TieredScheduler::new(cfg_multi, None).run(jobs, exec);

        assert_eq!(single.results.len(), multi.results.len());
        for (a, b) in single.results.iter().zip(multi.results.iter()) {
            assert_eq!(a.job_id, b.job_id);
            assert_eq!(a.queue_rank, b.queue_rank);
            assert_eq!(a.status, b.status);
            assert_eq!(a.outcome, b.outcome);
            assert_eq!(a.actual_cost_ms, b.actual_cost_ms);
        }
        assert_eq!(single.total_compute_ms, multi.total_compute_ms);
        assert_eq!(single.rejected_jobs, multi.rejected_jobs);
        assert_eq!(single.accepted_jobs, multi.accepted_jobs);
    }

    #[test]
    fn cached_rejection_triggers_early_stop_and_empty_queue_is_undetermined() {
        let empty = TieredScheduler::new(SchedulerConfig::optimized(2, 5_000), None)
            .run(vec![], |_| (accept("unused"), 0));
        assert!(matches!(empty.overall_outcome, Outcome::Undetermined(_)));

        let cache = FingerprintCache::new();
        let j1 = make_job("cached-fail", ValidationTier::Tier0Cache, 1.0, 50);
        let j2 = make_job(
            "downstream-perf",
            ValidationTier::Tier2Performance,
            0.2,
            700,
        );
        cache.insert(j1.fingerprint.clone(), reject("known failure"), 50);

        let ran = AtomicUsize::new(0);
        let report = TieredScheduler::new(SchedulerConfig::optimized(1, 5_000), Some(&cache)).run(
            vec![j1, j2],
            |job| {
                ran.fetch_add(1, Ordering::SeqCst);
                (accept("ok"), job.estimated_cost_ms)
            },
        );

        assert_eq!(ran.load(Ordering::SeqCst), 0);
        assert_eq!(report.cache_hits, 1);
        assert_eq!(report.cancelled_jobs, 1);
        assert_eq!(report.saved_compute_ms, 750);
        assert!(matches!(report.overall_outcome, Outcome::Reject(_)));
    }
}
