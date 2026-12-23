//! Finite conformance for one receiver per (resource, history, epoch).
//! The data-only interpreter is cross-checked against Lean in a mixed replay.
use super::{accept, digest, exit_code, reject, report_check, unknown, Measurements, Observation};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;

const ADAPTER: &str = include_str!("ReservationReplay.lean");
// The sealed companion pins the model, theorem statements, toolchain and imports.
const LEGACY_PACKAGE: &str = "f1862e3b3af9a7acf06d60078e8feede7dfeab1f57cf2c509078821e5049c0c8";
const PACKAGE: &str = "b50d62a9c4f27343ddf5df13d0bf30a161db13168d3002661cd122efb8e76f26";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Contract {
    schema: Version,
    resource: String,
    steps_per_epoch: usize,
    binding: Binding,
}

#[derive(Deserialize, Serialize, Clone, Copy)]
enum Version {
    #[serde(rename = "scribe-reservation-v1")]
    Legacy,
    #[serde(rename = "scribe-reservation-v2")]
    V2,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Binding {
    TransitionsOnly,
    AcceptedOutputSha256,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Trace {
    resource: String,
    history: u64,
    epoch: u64,
    steps: Vec<Step>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Step {
    seq: usize,
    action: Action,
    before: Slot,
    after: Slot,
    observed: Vec<String>,
    accepted: Vec<String>,
}

#[derive(Deserialize, Serialize, Copy, Clone, PartialEq, Eq, Debug)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Slot {
    Fresh {},
    Reserved { owner: u32 },
    Spent {},
    Retired {},
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    Reserve { owner: u32 },
    Deliver { owner: u32, payload: String },
    Restart {},
    Retire {},
}

impl Trace {
    pub(super) fn validate(&self) -> Result<(), String> {
        fn label(payload: &str) -> bool {
            payload.len() == 64
                && payload
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        }
        if self.resource.trim().is_empty() || !(1..=4096).contains(&self.steps.len()) {
            return Err("trace requires a resource and 1..4096 steps".into());
        }
        for step in &self.steps {
            if step.seq >= 4096 {
                return Err("trace sequence number exceeds 4095".into());
            }
            if let Action::Deliver { payload, .. } = &step.action {
                if !label(payload) {
                    return Err("delivery payload must be a canonical SHA-256 label".into());
                }
            }
            for delta in [&step.observed, &step.accepted] {
                if delta.len() > 1 || delta.iter().any(|value| !label(value)) {
                    return Err(
                        "event delta must contain zero or one canonical SHA-256 label".into(),
                    );
                }
            }
        }
        Ok(())
    }
}

impl Slot {
    fn label(self) -> String {
        match self {
            Self::Fresh {} => "fresh".into(),
            Self::Reserved { owner } => format!("reserved:{owner}"),
            Self::Spent {} => "spent".into(),
            Self::Retired {} => "retired".into(),
        }
    }

    // Always advance from the model state, never from a reported post-state.
    fn apply(self, action: &Action) -> (Self, Option<&str>, Option<&str>) {
        use Slot::*;
        match (self, action) {
            (Fresh {}, Action::Reserve { owner }) => (Reserved { owner: *owner }, None, None),
            (
                Reserved { owner },
                Action::Deliver {
                    owner: sender,
                    payload,
                },
            ) if owner == *sender => (Spent {}, Some(payload), Some(payload)),
            (_, Action::Deliver { payload, .. }) => (self, Some(payload), None),
            (Reserved { .. }, Action::Restart {}) | (_, Action::Retire {}) => {
                (Retired {}, None, None)
            }
            _ => (self, None, None),
        }
    }
}

fn output_id(row: &Observation, contract: &Contract, encoding: &str) -> String {
    // Population validation has already established canonical 32-digit words.
    let mut hash = Sha256::new();
    if let Version::V2 = contract.schema {
        hash.update(b"scribe-reservation-v2/accepted_output_sha256\0");
        hash.update((contract.resource.len() as u64).to_be_bytes());
        hash.update(contract.resource.as_bytes());
        // Both supported encoding tags occupy exactly eleven ASCII bytes.
        hash.update(encoding.as_bytes());
    }
    hash.update(row.history.to_be_bytes());
    hash.update(row.epoch.to_be_bytes());
    if let Version::V2 = contract.schema {
        hash.update((row.output.len() as u64).to_be_bytes());
    }
    for word in &row.output {
        let bits = u128::from_str_radix(word, 16).expect("validated population word");
        hash.update(bits.to_be_bytes());
    }
    format!("{:x}", hash.finalize())
}

#[derive(Default)]
struct Replay {
    actions: String,
    predictions: String,
    steps: usize,
    observed: usize,
    accepted: usize,
    first: Option<Value>,
}

impl Replay {
    fn record_divergence(
        &mut self,
        row: &Observation,
        seq: usize,
        field: &str,
        expected: impl Serialize,
        actual: impl Serialize,
    ) {
        if self.first.is_none() {
            self.first = Some(
                json!({"history": row.history, "epoch": row.epoch, "seq": seq,
                "field":field, "expected":expected, "actual":actual}),
            );
        }
    }

    fn trace(&mut self, row: &Observation, contract: &Contract, encoding: &str) {
        let Some(trace) = &row.trace else {
            self.record_divergence(row, 0, "trace", "required", Value::Null);
            return;
        };
        if (trace.history, trace.epoch, &trace.resource)
            != (row.history, row.epoch, &contract.resource)
        {
            self.record_divergence(
                row,
                0,
                "identity",
                (row.history, row.epoch, &contract.resource),
                (trace.history, trace.epoch, &trace.resource),
            );
        }
        if trace.steps.len() != contract.steps_per_epoch {
            self.record_divergence(
                row,
                0,
                "step_count",
                contract.steps_per_epoch,
                trace.steps.len(),
            );
            return;
        }
        self.actions.push_str("begin\n");
        let mut state = Slot::Fresh {};
        let mut accepted_id = None;
        for (i, event) in trace.steps.iter().enumerate() {
            match &event.action {
                Action::Reserve { owner } => writeln!(self.actions, "reserve {owner}").unwrap(),
                Action::Deliver { owner, payload } => {
                    writeln!(self.actions, "deliver {owner} {payload}").unwrap();
                }
                Action::Restart {} => self.actions.push_str("restart\n"),
                Action::Retire {} => self.actions.push_str("retire\n"),
            }
            let (after, seen, taken) = state.apply(&event.action);
            writeln!(
                self.predictions,
                "{} {} {} {}",
                state.label(),
                after.label(),
                u8::from(seen.is_some()),
                u8::from(taken.is_some())
            )
            .unwrap();
            if event.seq != i {
                self.record_divergence(row, i, "seq", i, event.seq);
            }
            if event.before != state {
                self.record_divergence(row, i, "before", state, event.before);
            }
            if event.after != after {
                self.record_divergence(row, i, "after", after, event.after);
            }
            if event.observed.iter().map(String::as_str).ne(seen) {
                self.record_divergence(row, i, "observed", seen.as_slice(), &event.observed);
            }
            if event.accepted.iter().map(String::as_str).ne(taken) {
                self.record_divergence(row, i, "accepted", taken.as_slice(), &event.accepted);
            }
            self.steps += 1;
            self.observed += event.observed.len();
            self.accepted += event.accepted.len();
            if let Some(payload) = taken {
                accepted_id = Some((i, payload));
            }
            state = after;
        }
        if matches!(contract.binding, Binding::AcceptedOutputSha256) {
            let expected = output_id(row, contract, encoding);
            if accepted_id.map(|(_, id)| id) != Some(&expected) {
                self.record_divergence(
                    row,
                    accepted_id.map_or(trace.steps.len(), |(i, _)| i),
                    "accepted_output_sha256",
                    expected,
                    accepted_id.map(|(_, p)| p),
                );
            }
        }
    }

    fn cross_check(&self, lake: &Path) -> Result<(), String> {
        // Only this build's fixed adapter is executable. Send normalized data
        // through a file descriptor so large batches cannot deadlock on pipes.
        let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
        let source = temp.path().join("ReservationReplay.lean");
        let input = temp.path().join("actions");
        std::fs::write(&source, ADAPTER).map_err(|e| e.to_string())?;
        std::fs::write(&input, &self.actions).map_err(|e| e.to_string())?;
        let result =
            proof_pilot::lean_runner::without_provider_credentials(&mut Command::new("lake"))
                .current_dir(lake)
                .args(["env", "lean", "--run"])
                .arg(source)
                .stdin(std::fs::File::open(input).map_err(|e| e.to_string())?)
                .output()
                .map_err(|e| format!("reservation replay: {e}"))?;
        if !result.status.success() {
            return Err(format!(
                "Lean reservation replay failed: {}",
                String::from_utf8_lossy(&result.stderr)
            ));
        }
        if result.stdout != self.predictions.as_bytes() {
            return Err("Lean step output and local reservation interpreter disagree".into());
        }
        Ok(())
    }
}

impl Contract {
    pub(super) fn worker_resource(&self) -> Option<&str> {
        self.resource.strip_prefix("worker-v1/")
    }

    pub(super) fn binds_worker(&self, hash: &str) -> bool {
        self.worker_resource() == Some(hash)
            && self.steps_per_epoch == 2
            && matches!(self.schema, Version::V2)
            && matches!(self.binding, Binding::AcceptedOutputSha256)
    }

    pub fn validate(&self, manifest: &super::Manifest) -> Result<(), String> {
        let package = match self.schema {
            Version::Legacy => LEGACY_PACKAGE,
            Version::V2 => PACKAGE,
        };
        if self.resource.trim().is_empty()
            || !(1..=4096).contains(&self.steps_per_epoch)
            || manifest.population.is_none()
            || manifest.claim_id.as_deref() != Some("reservation-at-most-once")
            || manifest.claim_sha256.as_deref() != Some(package)
        {
            return Err("reservation requires a resource, 1..4096 steps, a population and the companion pinned for its schema".into());
        }
        Ok(())
    }

    pub fn verify(
        &self,
        data: Option<&Measurements>,
        lake: Option<&Path>,
    ) -> Result<(Value, i32), String> {
        let mut run = Replay::default();
        let mut lean_steps = 0;
        let result = match data.and_then(|m| m.bound.as_ref()) {
            None => unknown("verified population unavailable"),
            Some(Err(_)) => reject("invalid observation population"),
            Some(Ok(bound)) => {
                for row in data
                    .and_then(|m| m.observations.as_deref())
                    .unwrap_or_default()
                {
                    run.trace(row, self, bound.encoding);
                }
                if let Some(path) = lake.filter(|_| run.steps != 0) {
                    run.cross_check(path)?;
                    lean_steps = run.steps;
                }
                if run.first.is_some() {
                    reject("recorded execution diverges from the reservation contract")
                } else if lean_steps == 0 {
                    unknown("local trace checks passed. Supply the trusted companion for direct Lean replay")
                } else {
                    accept(
                        "recorded transitions match baseline Lean execution on this finite sample",
                    )
                }
            }
        };
        let code = exit_code(&result);
        let mut row = report_check("finite_trace_replay", result);
        row["contract"] = json!(self);
        row["model"] = json!("Butterfly.Reservation.step .baseline");
        row["adapter_sha256"] = json!(digest(ADAPTER.as_bytes()));
        row["steps_checked"] = json!(run.steps);
        row["lean_steps"] = json!(lean_steps);
        row["lean_execution"] = if lean_steps == 0 {
            Value::Null
        } else {
            json!("lean_interpreter")
        };
        row["recorded_observations"] = json!(run.observed);
        row["recorded_acceptances"] = json!(run.accepted);
        row["first_divergence"] = json!(run.first);
        Ok((row, code))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v2_label_uses_utf8_byte_count_and_fixed_width_fields() {
        let contract = Contract {
            schema: Version::V2,
            resource: "Δ".into(),
            binding: Binding::AcceptedOutputSha256,
            steps_per_epoch: 2,
        };
        let row: Observation = serde_json::from_value(json!({
            "history": u64::MAX, "epoch": 7,
            "output": ["0".repeat(32), "f".repeat(32)],
            "reference": ["0".repeat(32), "f".repeat(32)]
        }))
        .unwrap();
        assert_eq!(
            output_id(&row, &contract, "i128_hex_be"),
            "feba416540d8afe02a4c8f71ca2b998ba2e8ff7ebd68fa57a269a10598191de0"
        );
    }

    #[test]
    fn published_schema_covers_the_captured_traces() {
        let schema =
            serde_json::from_str(include_str!("../../../../schema/reservation-trace-v1.json"))
                .unwrap();
        let validator = jsonschema::validator_for(&schema).unwrap();
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/evidence/m4-seeded/measurements.json");
        let fixture: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let rows = fixture["observations"].as_array().unwrap();
        assert_eq!(rows.len(), 128);
        for row in rows {
            validator.validate(&row["trace"]).unwrap();
        }
        let mut bad = rows[0]["trace"].clone();
        bad["steps"][0]["action"]["owner"] = json!(7);
        assert!(!validator.is_valid(&bad));
        assert!(serde_json::from_value::<Trace>(bad).is_err());
    }

    #[test]
    fn restart_burns_outstanding_reservation_and_preserves_terminal_states() {
        let restart = Action::Restart {};
        let reserved = Slot::Reserved { owner: 7 };
        assert_eq!(reserved.apply(&restart), (Slot::Retired {}, None, None));
        for slot in [Slot::Fresh {}, Slot::Spent {}, Slot::Retired {}] {
            assert_eq!(slot.apply(&restart), (slot, None, None));
        }
    }

    #[test]
    fn payload_is_observed_even_when_refused() {
        let a = Action::Deliver {
            owner: 7,
            payload: "first".into(),
        };
        let b = Action::Deliver {
            owner: 7,
            payload: "retry".into(),
        };
        let state = Slot::Reserved { owner: 7 };
        let (spent, seen, taken) = state.apply(&a);
        assert_eq!(
            (spent, seen, taken),
            (Slot::Spent {}, Some("first"), Some("first"))
        );
        assert_eq!(spent.apply(&b), (spent, Some("retry"), None));
        let other = Slot::Reserved { owner: 8 };
        assert_eq!(other.apply(&a), (other, Some("first"), None));
    }
}
