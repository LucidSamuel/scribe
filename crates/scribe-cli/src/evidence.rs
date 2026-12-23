//! Evidence packages contain data only. Only an explicit CLI argument may
//! select a trusted Lean project. An experiment cannot launch a verifier.
mod population;
mod provenance;
mod reservation;
mod worker;
use crate::verdict::report_check;
use clap::{Args, Subcommand, ValueEnum};
use population::{Bound, Observation, Population};
use scribe_claim::{Artifact, ClaimPackage};
use scribe_core::{Diagnostics, Evidence, Outcome, Reason};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

#[derive(Args)]
pub(crate) struct EvidenceArgs {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Check evidence.json and recalculate claims from a pinned JSON input.
    Verify(Verify),
}

#[derive(Args)]
struct Verify {
    directory: PathBuf,
    #[command(flatten)]
    policy: provenance::Policy,
    #[arg(long, value_enum, default_value = "text")]
    format: Format,
    /// Independently supplied CPU model and prompt plan. This file is data only.
    #[arg(long)]
    worker_plan: Option<PathBuf>,
    /// Also replay this trusted Lean package. Lake may run project code.
    #[arg(long)]
    claim: Option<PathBuf>,
    /// Artifact root for the explicit Lean package.
    #[arg(long, requires = "claim")]
    root: Option<PathBuf>,
    #[arg(long, requires = "claim")]
    lake_dir: Option<PathBuf>,
    #[arg(long, requires = "claim")]
    lean_src_dir: Option<PathBuf>,
    /// Save this replay's private receipt to a new file, even on a failed data target.
    #[arg(long, requires = "claim")]
    receipt_out: Option<PathBuf>,
}

#[derive(Clone, Copy, ValueEnum)]
enum Format {
    Text,
    Json,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema_version: u32,
    experiment: String,
    input: Artifact,
    checks: Vec<Check>,
    population: Option<Population>,
    reservation: Option<reservation::Contract>,
    worker_plan_sha256: Option<String>,
    provenance: Option<provenance::Record>,
    assumptions: Vec<String>,
    limitations: Vec<String>,
    /// Identifies a required companion, never a path or a command.
    claim_id: Option<String>,
    claim_sha256: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Check {
    id: String,
    operation: String,
    unit: String,
    expected: Option<u64>,
    ledger_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expected_samples: Option<u64>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Source {
    Synthetic,
    LocalFixture,
    RecordedFixture,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Measurements {
    source: Source,
    worker: Option<worker::Identity>,
    layers: Option<u64>,
    ms_per_layer: Option<u64>,
    frame_bytes: Option<Vec<u64>>,
    oracle_match: Option<Vec<bool>>,
    host_ns: Option<Vec<u64>>,
    loopback_ns: Option<Vec<u64>>,
    projection: Option<Projection>,
    comparison: Option<Comparison>,
    observations: Option<Vec<Observation>>,
    #[serde(skip)]
    bound: Option<Result<Bound, Outcome>>,
    // Per-input laziness preserves the original measurements and avoids
    // repeated selection for multiple checks with different targets.
    #[serde(skip)]
    host_median: std::cell::OnceCell<Result<u64, Outcome>>,
    #[serde(skip)]
    loopback_median: std::cell::OnceCell<Result<u64, Outcome>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Comparison {
    output: Option<Vec<i64>>,
    reference: Option<Vec<i64>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Projection {
    fixed_ns: Option<u64>,
    rtt_ns: Option<u64>,
    link_gbps: Option<u64>,
}

// Full-duplex frame pairs, half a round trip apiece. Round the sum up
// once, to the next whole nanosecond. One Gbit/s is one bit per ns.
fn projected_ns(frames: &[u64], model: &Projection) -> Result<u64, Outcome> {
    let rate = u128::from(
        model
            .link_gbps
            .ok_or_else(|| unknown("missing link_gbps"))?,
    );
    if rate == 0 {
        return Err(unknown("link rate must be positive"));
    }
    let transfer = u128::from(total_bytes(frames)?) * 8;
    let propagation =
        u128::from(model.rtt_ns.ok_or_else(|| unknown("missing rtt_ns"))?) * frames.len() as u128;
    let fraction = (propagation % 2 * rate + transfer % rate * 2).div_ceil(2 * rate);
    (u128::from(model.fixed_ns.ok_or_else(|| unknown("missing fixed_ns"))?)
        + propagation / 2
        + transfer / rate
        + fraction)
        .try_into()
        .map_err(|_| unknown("projected latency exceeds u64"))
}

fn total_bytes(frames: &[u64]) -> Result<u64, Outcome> {
    frames
        .iter()
        .copied()
        .try_fold(0_u64, u64::checked_add)
        .ok_or_else(|| unknown("frame bytes exceed u64"))
}

fn p50(samples: &Option<Vec<u64>>) -> Result<u64, Outcome> {
    let mut samples = samples
        .clone()
        .filter(|v| !v.is_empty())
        .ok_or_else(|| unknown("missing timing samples"))?;
    let rank = (samples.len() - 1) / 2;
    Ok(*samples.select_nth_unstable(rank).1)
}

fn accept(summary: &str) -> Outcome {
    Outcome::Accept(Evidence {
        summary: summary.into(),
        details: vec![],
    })
}
fn reject(summary: &str) -> Outcome {
    Outcome::Reject(Diagnostics {
        summary: summary.into(),
        details: vec![],
    })
}
fn unknown(summary: &str) -> Outcome {
    Outcome::Undetermined(Reason {
        summary: summary.into(),
    })
}

fn exit_code(outcome: &Outcome) -> i32 {
    match outcome {
        Outcome::Accept(_) => 0,
        Outcome::Undetermined(_) => 1,
        Outcome::Reject(_) => 2,
    }
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

// Bound memory and refuse directories and special files. Keep package contents
// immutable while checking. The very bytes hashed are the bytes evaluated.
fn read(path: &Path) -> io::Result<Vec<u8>> {
    const LIMIT: u64 = 16 * 1024 * 1024;
    if !path.metadata()?.is_file() {
        return Err(io::Error::other("expected a regular file"));
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(io::Error::other("file exceeds 16 MiB"));
    }
    Ok(bytes)
}

impl Manifest {
    fn validate(&self) -> Result<(), String> {
        if self.schema_version != 1
            || self.experiment.trim().is_empty()
            || !(1..=32).contains(&self.checks.len())
            || self.claim_id.is_some() != self.claim_sha256.is_some()
            || self.claim_id.as_ref().is_some_and(|s| s.trim().is_empty())
        {
            return Err(
                "expected v1, named experiment, 1..32 checks and paired companion ID/digest".into(),
            );
        }
        for hash in std::iter::once(&self.input.sha256)
            .chain(&self.claim_sha256)
            .chain(&self.worker_plan_sha256)
        {
            if hash.len() != 64
                || !hash
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            {
                return Err("expected a lowercase SHA-256 digest".into());
            }
        }
        if let Some(contract) = &self.reservation {
            contract.validate(self)?;
        }
        if let Some(population) = &self.population {
            population.validate()?;
            if !self.checks.iter().any(|c| c.operation == "word_mismatches") {
                return Err("population requires a word_mismatches check".into());
            }
        }
        let mut ids = BTreeSet::new();
        for c in &self.checks {
            if c.expected_samples.is_some()
                && (c.expected_samples == Some(0)
                    || !matches!(
                        c.operation.as_str(),
                        "host_p50"
                            | "loopback_p50"
                            | "word_mismatches"
                            | "reported_matches"
                            | "all_reported_matches"
                            | "frame_count"
                            | "directional_bytes"
                            | "projected_latency"
                            | "projected_latency_at_most"
                    ))
            {
                return Err(
                    "expected_samples requires a positive count and a sampled operation".into(),
                );
            }
            if c.id.trim().is_empty()
                || !ids.insert(&c.id)
                || c.operation.trim().is_empty()
                || c.unit.trim().is_empty()
                || c.expected.is_some() == c.ledger_id.is_some()
                || c.ledger_id
                    .as_ref()
                    .is_some_and(|s| s.trim().is_empty() || self.claim_id.is_none())
            {
                return Err("each check needs a unique id, operation, unit and either expected or a companion ledger_id".into());
            }
        }
        Ok(())
    }
}

impl Check {
    // A ledger target must reference this exact data, even if the Lean
    // package labels its measurement file differently.
    fn target(&self, claim: Option<&ClaimPackage>, input: &Artifact) -> Result<u64, Outcome> {
        if let Some(expected) = self.expected {
            return Ok(expected);
        }
        let package = claim.ok_or_else(|| unknown("trusted companion claim unavailable"))?;
        let cost = package
            .cost_ledger
            .iter()
            .find(|c| Some(&c.id) == self.ledger_id.as_ref())
            .ok_or_else(|| unknown("ledger entry unavailable"))?;
        if cost.unit != self.unit
            || !cost
                .evidence
                .iter()
                .any(|id| package.artifacts[id].sha256 == input.sha256)
        {
            return Err(reject("ledger unit or measurement binding mismatch"));
        }
        cost.quantity
            .parse()
            .map_err(|_| unknown("only unsigned integer ledger entries are supported"))
    }

    fn evaluate(&self, data: Option<&Measurements>, target: Result<u64, Outcome>) -> (Value, i32) {
        let (method, unit) = match self.operation.as_str() {
            "serialized_latency" => ("derivation", "ms"),
            "frame_count" => ("trace_accounting", "frames"),
            "word_mismatches" => ("finite_test", "words"),
            "directional_bytes" => ("trace_accounting", "bytes"),
            "reported_matches" | "all_reported_matches" => ("trace_accounting", "epochs"),
            "host_p50" | "loopback_p50" => (
                if matches!(data.map(|d| &d.source), Some(Source::Synthetic)) {
                    "simulation"
                } else {
                    "measurement"
                },
                "ns",
            ),
            "projected_latency" | "projected_latency_at_most" => ("derivation", "ns"),
            _ => ("unsupported", ""),
        };
        let mut actual = None;
        let outcome = match (target.as_ref(), data) {
            (_, None) => unknown("verified input unavailable"),
            (Err(e), _) => e.clone(),
            _ if method == "unsupported" => unknown("unsupported calculation"),
            _ if self.unit != unit => reject("unit does not match calculation"),
            (Ok(expected), Some(m)) => match self.calculate(m) {
                Ok(n) => {
                    actual = Some(n);
                    let samples = self.samples(m);
                    if self.expected_samples.is_some() && samples != self.expected_samples {
                        reject("sample count differs from expected_samples")
                    } else if self.operation == "all_reported_matches" && samples != Some(n) {
                        reject("at least one reported match flag is false")
                    } else {
                        let met = if self.operation == "projected_latency_at_most" {
                            n <= *expected
                        } else {
                            n == *expected
                        };
                        if met {
                            accept("record satisfies the stated comparison")
                        } else {
                            reject("record does not satisfy the stated comparison")
                        }
                    }
                }
                Err(reason) => reason,
            },
        };
        let code = exit_code(&outcome);
        let mut row = report_check(method, outcome);
        if let Some(data) = data {
            if let Some(count) = self.samples(data) {
                row["sample_count"] = json!(count);
            }
        }
        row["check"] = json!(self);
        row["target"] = json!(target.ok());
        row["actual"] = json!(actual);
        (row, code)
    }

    fn samples(&self, m: &Measurements) -> Option<u64> {
        let count = match self.operation.as_str() {
            "host_p50" => m.host_ns.as_ref().map(Vec::len),
            "loopback_p50" => m.loopback_ns.as_ref().map(Vec::len),
            "word_mismatches" => {
                if let Some(b) = &m.bound {
                    return b.as_ref().ok().map(|b| b.words);
                }
                m.comparison.as_ref()?.reference.as_ref().map(Vec::len)
            }
            "reported_matches" | "all_reported_matches" => m.oracle_match.as_ref().map(Vec::len),
            "frame_count"
            | "directional_bytes"
            | "projected_latency"
            | "projected_latency_at_most"
                if self.expected_samples.is_some() =>
            {
                m.frame_bytes.as_ref().map(Vec::len)
            }
            _ => None,
        };
        count.map(|n| n as u64)
    }

    fn calculate(&self, m: &Measurements) -> Result<u64, Outcome> {
        let per_epoch = matches!(
            self.operation.as_str(),
            "word_mismatches" | "reported_matches" | "all_reported_matches" | "host_p50"
        );
        let required = self.expected_samples.is_some()
            || self.operation == "all_reported_matches"
            || (per_epoch && m.bound.is_some());
        let missing = || {
            if required {
                reject("required samples are missing")
            } else {
                unknown("missing measurement")
            }
        };
        if per_epoch {
            if let Some(bound) = &m.bound {
                let bound = bound.as_ref().map_err(Clone::clone)?;
                if self.operation == "word_mismatches" {
                    return Ok(bound.mismatches);
                }
            }
        }
        if required && self.samples(m).unwrap_or_default() == 0 {
            return Err(missing());
        }
        match self.operation.as_str() {
            "serialized_latency" => m
                .layers
                .ok_or_else(missing)?
                .checked_mul(m.ms_per_layer.ok_or_else(missing)?)
                .ok_or_else(|| unknown("product exceeds u64")),
            "frame_count" => Ok(m.frame_bytes.as_ref().ok_or_else(missing)?.len() as u64),
            "directional_bytes" => total_bytes(m.frame_bytes.as_ref().ok_or_else(missing)?),
            "reported_matches" | "all_reported_matches" => Ok(m
                .oracle_match
                .as_ref()
                .filter(|v| !v.is_empty())
                .ok_or_else(missing)?
                .iter()
                .filter(|&&b| b)
                .count() as u64),
            "word_mismatches" => {
                let pair = m.comparison.as_ref().ok_or_else(missing)?;
                let output = pair.output.as_ref().ok_or_else(missing)?;
                let reference = pair.reference.as_ref().ok_or_else(missing)?;
                if output.len() != reference.len() {
                    return Err(reject("output and reference lengths differ"));
                }
                if output.is_empty() {
                    return Err(unknown("empty comparison"));
                }
                Ok(output.iter().zip(reference).filter(|(a, b)| a != b).count() as u64)
            }
            "host_p50" => m.host_median.get_or_init(|| p50(&m.host_ns)).clone(),
            "loopback_p50" => m
                .loopback_median
                .get_or_init(|| p50(&m.loopback_ns))
                .clone(),
            "projected_latency" | "projected_latency_at_most" => projected_ns(
                m.frame_bytes
                    .as_ref()
                    .filter(|v| !v.is_empty())
                    .ok_or_else(missing)?,
                m.projection.as_ref().ok_or_else(missing)?,
            ),
            _ => Err(unknown("unsupported calculation")),
        }
    }
}

fn verify(args: &Verify) -> Result<(Value, i32), String> {
    let root = args.directory.canonicalize().map_err(|e| e.to_string())?;
    let manifest = root.join("evidence.json");
    if manifest.is_symlink() {
        return Err("manifest must not be a symlink".into());
    }
    let bytes = read(&manifest).map_err(|e| e.to_string())?;
    let m: Manifest = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    m.validate()?;
    let mut data = None;
    let mut actual_digest = None;
    let integrity = match m.input.resolve("input", &root).and_then(|path| read(&path)) {
        Ok(raw) => {
            let hash = digest(&raw);
            let matches = hash == m.input.sha256;
            actual_digest = Some(hash);
            if matches {
                data = Some(
                    serde_json::from_slice::<Measurements>(&raw)
                        .map_err(|e| format!("invalid measurement: {e}"))?,
                );
                accept("input SHA-256 matched")
            } else {
                reject("SHA-256 mismatch")
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => unknown("missing input file"),
        Err(e) if e.kind() == io::ErrorKind::InvalidInput => reject(&e.to_string()),
        Err(e) => return Err(e.to_string()),
    };
    if let Some(measurements) = &mut data {
        if let Some(population) = &m.population {
            if measurements.comparison.is_some()
                || measurements.oracle_match.is_some()
                || measurements.host_ns.is_some()
            {
                return Err("population cannot mix observations with parallel vectors, flags or host timings".into());
            }
            let rows = measurements.observations.as_deref().unwrap_or_default();
            if m.reservation.is_none() && rows.iter().any(|r| r.trace.is_some()) {
                return Err("trace requires a reservation contract".into());
            }
            // Reject malformed traces even if a population or an earlier step diverges.
            for trace in rows.iter().filter_map(|row| row.trace.as_ref()) {
                trace.validate()?;
            }
            measurements.bound = Some(population.bind(rows));
            if matches!(measurements.bound, Some(Ok(_))) {
                // A missing value invalidates its whole population. Never filter it out.
                measurements.oracle_match = rows.iter().map(|row| row.oracle_match).collect();
                measurements.host_ns = rows.iter().map(|row| row.host_ns).collect();
            }
        } else if measurements.observations.is_some() {
            return Err("observations require a manifest population".into());
        }
    }
    let worker = worker::verify(&m, data.as_ref(), args.worker_plan.as_deref())?;
    let lake = args
        .claim
        .as_ref()
        .map(|_| crate::orchestrate::resolve_lake_path(args.lake_dir.clone()));
    let formal = if let (Some(path), Some(lake)) = (&args.claim, &lake) {
        // The adapter imports the exact module declared in the pinned package.
        if m.reservation.is_some() {
            let model_root = args.root.as_deref().unwrap_or(Path::new(".")).join("lean");
            let project = lake.canonicalize().map_err(|e| e.to_string())?;
            if project != model_root.canonicalize().map_err(|e| e.to_string())?
                || lake
                    .join(args.lean_src_dir.as_deref().unwrap_or(Path::new(".")))
                    .canonicalize()
                    .map_err(|e| e.to_string())?
                    != project
            {
                return Err(
                    "reservation replay requires the pinned project's lean/ module root".into(),
                );
            }
        }
        let companion = m
            .claim_id
            .as_deref()
            .zip(m.claim_sha256.as_deref())
            .ok_or("companion claim_id or claim_sha256 mismatch")?;
        let pair = crate::claim::coverage(
            path,
            args.root.as_deref().unwrap_or(Path::new(".")),
            lake,
            args.lean_src_dir.as_deref(),
            args.receipt_out.as_deref(),
            companion,
        )?;
        if m.claim_id.as_ref() != Some(&pair.0.claim_id)
            || pair.1["subject"]["package_sha256"].as_str() != m.claim_sha256.as_deref()
        {
            return Err("companion claim_id or claim_sha256 mismatch".into());
        }
        Some(pair)
    } else {
        None
    };
    let (checks, codes): (Vec<_>, Vec<_>) = m
        .checks
        .iter()
        .map(|c| {
            c.evaluate(
                data.as_ref(),
                c.target(formal.as_ref().map(|v| &v.0), &m.input),
            )
        })
        .unzip();
    let correspondence = m
        .reservation
        .as_ref()
        .map(|contract| contract.verify(data.as_ref(), lake.as_deref()))
        .transpose()?;
    let missing_claim = m.claim_id.is_some() && formal.is_none();
    let code = codes
        .into_iter()
        .fold(exit_code(&integrity), i32::max)
        .max(i32::from(missing_claim))
        .max(worker.as_ref().map_or(0, |(_, code)| *code))
        .max(correspondence.as_ref().map_or(0, |(_, code)| *code));
    let provenance = args.policy.verify(&root, &bytes, &m, data.as_ref(), code)?;
    let code = code.max(provenance.as_ref().map_or(0, |(_, n)| *n));
    let integrity = report_check("sha256", integrity);
    let mut gaps = vec![
        json!({"scope":"input provenance","coverage":"unverified","reason":"A matching digest identifies bytes. The recording process and source label remain unverified."}),
        json!({"scope":"execution","coverage":"unverified","reason":"No hardware attestation, production performance or end-to-end privacy check."}),
    ];
    if provenance.is_some() {
        gaps[0] = json!({"scope":"execution provenance","coverage":"unverified",
            "reason":"A valid signature authenticates the collector statement. It cannot prove honest execution, complete logging, host identity, clock accuracy or ledger persistence."});
    } else if correspondence.is_some() {
        gaps.push(json!({"scope":"trace provenance and generalization","coverage":"unverified",
            "reason":"The check covers supplied serialized events only. It cannot authenticate the recorder, establish complete logging, or prove behavior on other executions."}));
    }
    if worker.is_some() && provenance.is_none() {
        gaps.push(json!({"scope":"worker identity and timing","coverage":"unverified",
            "reason":"Logit replay checks the supplied plan. It does not authenticate the process, runtime, timing, hardware or freshness of this run."}));
    }
    if missing_claim {
        gaps.push(json!({"scope":"companion proof","coverage":"unverified","reason":"Supply --claim with trusted inputs to replay this package."}));
    }
    let mut report = json!({
        "schema":"scribe-evidence-report-v1",
        "outcome": match code {0=>"accept",2=>"reject",_=>"undetermined"},
        "exit_code":code,
        "checker": {"name": env!("CARGO_PKG_NAME"), "version": env!("CARGO_PKG_VERSION")},
        "experiment": m.experiment,
        "manifest_sha256": digest(&bytes),
        "input": m.input,
        "actual_sha256": actual_digest,
        "declared_source": data.as_ref().map(|m| &m.source),
        "artifact_integrity": integrity,
        "checks": checks,
        "assumptions": m.assumptions,
        "limitations": m.limitations,
        "required_claim_id": m.claim_id,
        "required_claim_sha256": m.claim_sha256,
        "formal": formal.map(|pair|pair.1),
        "gaps": gaps,
    });
    if let Some((check, _)) = provenance {
        report["provenance"] = check;
    }
    if let Some((check, _)) = worker {
        report["worker"] = check;
    }
    if let Some((check, _)) = correspondence {
        report["correspondence"] = check;
    }
    if let Some(population) = m.population {
        report["population"] = json!(population);
        report["observation_count"] = json!(data
            .as_ref()
            .and_then(|d| d.observations.as_ref())
            .map(Vec::len));
    }
    Ok((report, code))
}

fn print_report(r: &Value) {
    // Escape control characters in labels and metadata from external packages.
    fn label(v: &Value) -> String {
        v.as_str().unwrap_or("unknown").escape_debug().to_string()
    }
    let integrity = &r["artifact_integrity"];
    println!(
        "Experiment {}  {} (oracle unmeasured)",
        label(&r["experiment"]),
        label(&r["outcome"]).to_ascii_uppercase()
    );
    println!(
        "Input integrity {}  {}",
        label(&integrity["outcome"]).to_ascii_uppercase(),
        label(&integrity["reason"])
    );
    println!("Declared source {}", label(&r["declared_source"]));
    for c in r["checks"].as_array().unwrap() {
        println!(
            "  {:<12} {} ({})  actual {} / target {} {}",
            label(&c["outcome"]).to_ascii_uppercase(),
            label(&c["check"]["id"]),
            label(&c["method"]),
            c["actual"],
            c["target"],
            label(&c["check"]["unit"])
        );
        if c["outcome"] != "accept" {
            println!("               {}", label(&c["reason"]))
        }
    }
    if let Some(p) = r.get("provenance") {
        println!("Collector mode {}", label(&p["mode"]));
        for check in ["authentication", "freshness"] {
            println!(
                "  {check} {}  {}",
                label(&p[check]["outcome"]).to_ascii_uppercase(),
                label(&p[check]["reason"])
            );
        }
    }
    if let Some(c) = r.get("worker") {
        println!(
            "CPU model replay {}  {} predictions, {} logits",
            label(&c["outcome"]).to_ascii_uppercase(),
            c["predictions_checked"],
            c["logits_checked"]
        );
        println!("  {}", label(&c["reason"]));
        if !c["first_divergence"].is_null() {
            println!("  First divergence {}", c["first_divergence"]);
        }
    }
    if let Some(c) = r.get("correspondence") {
        println!(
            "Reservation correspondence {}  {} local steps, {} Lean steps",
            label(&c["outcome"]).to_ascii_uppercase(),
            c["steps_checked"],
            c["lean_steps"]
        );
        println!("  {}", label(&c["reason"]));
        if !c["first_divergence"].is_null() {
            println!("  First divergence {}", c["first_divergence"]);
        }
    }
    for key in ["assumptions", "limitations"] {
        println!("\nDeclared {key}");
        for line in r[key].as_array().unwrap() {
            println!("  {}", label(line))
        }
    }
    println!("\nCoverage gaps");
    for gap in r["gaps"].as_array().unwrap() {
        println!(
            "  UNVERIFIED  {} — {}",
            label(&gap["scope"]),
            label(&gap["reason"])
        );
    }
    if !r["formal"].is_null() {
        println!();
        crate::claim::print_coverage(&r["formal"]);
    }
}

pub(crate) fn run(args: EvidenceArgs) -> i32 {
    let Command::Verify(args) = args.command;
    match verify(&args) {
        Ok((r, code)) => {
            match args.format {
                Format::Json => println!("{}", serde_json::to_string_pretty(&r).unwrap()),
                Format::Text => print_report(&r),
            }
            code
        }
        Err(e) => {
            eprintln!("Evidence verification error: {e}");
            3
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn p50_is_nearest_rank_even_for_even_samples() {
        assert_eq!(p50(&Some(vec![100, 4, 9, 7])), Ok(7));
        assert_eq!(p50(&Some(vec![4, 1, 7])), Ok(4));
        assert!(p50(&Some(vec![])).is_err());
    }

    #[test]
    fn projection_rounds_once_after_adding_serialization_and_propagation() {
        let model = Projection {
            fixed_ns: Some(50),
            rtt_ns: Some(1),
            link_gbps: Some(16),
        };
        assert_eq!(projected_ns(&[1], &model), Ok(51));
        assert_eq!(projected_ns(&[2], &model), Ok(52));
        assert!(projected_ns(&[u64::MAX, 1], &model).is_err());
        assert!(projected_ns(
            &[1],
            &Projection {
                link_gbps: Some(0),
                ..model
            }
        )
        .is_err());
    }

    #[test]
    fn input_mismatch_is_not_an_empty_success() {
        let check = Check {
            id: "test".into(),
            operation: "word_mismatches".into(),
            unit: "words".into(),
            expected: Some(0),
            ledger_id: None,
            expected_samples: None,
        };
        for (output, reference, code) in [
            (vec![5], vec![4], 2),
            (vec![], vec![], 1),
            (vec![5], vec![], 2),
            (vec![5], vec![5], 0),
        ] {
            let measurements = serde_json::from_value(
                json!({"source":"synthetic","comparison":{"output":output,"reference":reference}}),
            )
            .unwrap();
            assert_eq!(check.evaluate(Some(&measurements), Ok(0)).1, code)
        }
    }
}
