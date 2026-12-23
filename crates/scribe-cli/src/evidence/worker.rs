//! Offline replay of an explicitly selected integer character model.
//! This verifier never imports Python or executes data from a capture.
use super::{
    accept, digest, exit_code, read, reject, report_check, unknown, Manifest, Measurements,
    Outcome, Source,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::Path;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Identity {
    plan_sha256: String,
    pub(super) worker_sha256: String,
    pub(super) runtime: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Prediction {
    context: [u8; 8],
    token: u8,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    schema: String,
    worker_sha256: String,
    prompts: Vec<String>,
    steps: usize,
    hidden: Vec<Vec<i8>>,
    hidden_bias: Vec<i32>,
    output: Vec<Vec<i8>>,
    output_bias: Vec<i32>,
}

fn prompt(s: &str) -> Option<[u8; 8]> {
    let bytes: [u8; 8] = s.as_bytes().try_into().ok()?;
    if !bytes.iter().all(|b| *b == b' ' || b.is_ascii_lowercase()) {
        return None;
    }
    Some(bytes.map(|b| if b == b' ' { 0 } else { b - b'a' + 1 }))
}

impl Plan {
    fn validate(&self) -> Result<(), String> {
        if self.schema != "scribe-char-mlp-v1"
            || self.worker_sha256.len() != 64
            || !self
                .worker_sha256
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            || !(1..=64).contains(&self.steps)
            || !(1..=64).contains(&self.prompts.len())
            || self.prompts.iter().any(|s| prompt(s).is_none())
            || self.hidden.len() != 64
            || self.hidden_bias.len() != 64
            || self.hidden.iter().any(|w| w.len() != 8 * 27)
            || self.output.len() != 27
            || self.output_bias.len() != 27
            || self.output.iter().any(|v| v.len() != 64)
        {
            return Err("invalid scribe-char-mlp-v1 plan, dimensions or prompt".into());
        }
        Ok(())
    }

    // Only model-derived tokens index the weights. Each hidden activation is bounded
    // by 2^31 + 8*128. Even 64 products and an i32 bias fit comfortably in i64.
    fn logits(&self, context: &[u8; 8]) -> [i64; 27] {
        let hidden: [i64; 64] = std::array::from_fn(|j| {
            let mut value = i64::from(self.hidden_bias[j]);
            for (i, token) in context.iter().enumerate() {
                value += i64::from(self.hidden[j][27 * i + usize::from(*token)]);
            }
            value.max(0)
        });
        std::array::from_fn(|k| {
            self.output[k]
                .iter()
                .zip(hidden)
                .fold(i64::from(self.output_bias[k]), |v, (weight, activation)| {
                    v + i64::from(*weight) * activation
                })
        })
    }
}

#[derive(Default)]
struct Replay {
    predictions: usize,
    mismatches: usize,
    first: Option<Value>,
}

impl Replay {
    fn compare(
        &mut self,
        epoch: u64,
        field: &str,
        expected: impl Serialize,
        actual: impl Serialize,
    ) {
        if self.first.is_none() {
            self.first =
                Some(json!({"epoch":epoch,"field":field,"expected":expected,"actual":actual}));
        }
    }

    fn run(&mut self, plan: &Plan, data: &Measurements) -> Outcome {
        let rows = data.observations.as_deref().unwrap_or_default();
        for (history, start) in plan.prompts.iter().enumerate() {
            let mut context = prompt(start).expect("validated prompt");
            for step in 0..plan.steps {
                let row = &rows[history * plan.steps + step];
                let Some(prediction) = &row.prediction else {
                    self.compare(row.epoch, "prediction", "required", Value::Null);
                    return reject("missing prediction");
                };
                if prediction.context != context {
                    self.compare(row.epoch, "context", context, prediction.context);
                }
                let scores = plan.logits(&context);
                let mut best = 0;
                for (i, score) in scores.iter().enumerate() {
                    if *score > scores[best] {
                        best = i;
                    }
                    let word = format!("{:032x}", i128::from(*score));
                    if row.output[i] != word || row.reference[i] != word {
                        self.mismatches += 1;
                        self.compare(
                            row.epoch,
                            "logit",
                            json!({"index":i,"word":word}),
                            json!({"output":row.output[i],"reference":row.reference[i]}),
                        );
                    }
                }
                if prediction.token != best as u8 {
                    self.compare(row.epoch, "token", best, prediction.token);
                }
                context.rotate_left(1);
                context[7] = best as u8;
                self.predictions += 1;
            }
        }
        if self.first.is_some() {
            reject("prediction differs from independent integer model replay")
        } else {
            accept("all contexts, signed logits and greedy tokens match the supplied plan")
        }
    }
}

pub(super) fn verify(
    m: &Manifest,
    data: Option<&Measurements>,
    path: Option<&Path>,
) -> Result<Option<(Value, i32)>, String> {
    let identity = data.and_then(|d| d.worker.as_ref());
    let Some(pin) = &m.worker_plan_sha256 else {
        if path.is_some()
            || identity.is_some()
            || m.reservation
                .as_ref()
                .is_some_and(|r| r.worker_resource().is_some())
            || data
                .and_then(|d| d.observations.as_ref())
                .is_some_and(|rows| rows.iter().any(|r| r.prediction.is_some()))
        {
            return Err("worker evidence requires worker_plan_sha256".into());
        }
        return Ok(None);
    };
    let resource = match &m.provenance {
        Some(r) => format!("{pin}/{}", r.challenge_sha256),
        None => pin.clone(),
    };
    if !m
        .reservation
        .as_ref()
        .is_some_and(|c| c.binds_worker(&resource))
    {
        return Err("worker requires v2 committed output delivery bound to its plan".into());
    }
    let mut replay = Replay::default();
    let mut actual = None;
    let outcome = if let Some(path) = path {
        let raw = read(path).map_err(|e| format!("worker plan: {e}"))?;
        actual = Some(digest(&raw));
        if actual.as_ref() != Some(pin) {
            reject("worker plan SHA-256 mismatch")
        } else {
            let plan: Plan =
                serde_json::from_slice(&raw).map_err(|e| format!("invalid worker plan: {e}"))?;
            plan.validate()?;
            match (data, identity) {
                (None, _) => unknown("verified measurements unavailable"),
                (_, None) => reject("missing worker identity"),
                (Some(d), Some(id))
                    if !matches!(d.source, Source::LocalFixture)
                        || id.plan_sha256 != *pin
                        || id.worker_sha256 != plan.worker_sha256
                        || id.runtime.trim().is_empty() =>
                {
                    reject("recorded worker identity or source differs from plan")
                }
                (Some(d), _)
                    if !matches!(d.bound, Some(Ok(_)))
                        || !m.population.as_ref().is_some_and(|p| {
                            p.worker_shape(plan.prompts.len() as u64, plan.steps as u64)
                        }) =>
                {
                    reject("population differs from worker request plan")
                }
                (Some(d), _) => replay.run(&plan, d),
            }
        }
    } else {
        unknown("supply --worker-plan with the trusted model and prompts")
    };
    let code = exit_code(&outcome);
    let mut report = report_check("integer_char_mlp_replay", outcome);
    report["plan_sha256"] = json!(pin);
    report["supplied_plan_sha256"] = json!(actual);
    report["recorded_worker"] = json!(identity);
    report["predictions_checked"] = json!(replay.predictions);
    report["logits_checked"] = json!(replay.predictions * 27);
    report["logit_mismatches"] = json!(replay.mismatches);
    report["first_divergence"] = json!(replay.first);
    Ok(Some((report, code)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zero() -> Plan {
        Plan {
            schema: "scribe-char-mlp-v1".into(),
            worker_sha256: "a".repeat(64),
            prompts: vec!["abcdefgh".into()],
            steps: 2,
            hidden: vec![vec![0; 216]; 64],
            hidden_bias: vec![0; 64],
            output: vec![vec![0; 64]; 27],
            output_bias: vec![0; 27],
        }
    }

    #[test]
    fn exact_signed_logits_at_extreme_weights() {
        let mut p = zero();
        p.hidden_bias.fill(i32::MAX);
        p.hidden.fill(vec![127; 216]);
        p.output[0].fill(-128);
        p.output_bias[0] = i32::MIN;
        p.validate().unwrap();
        let scores = p.logits(&[26; 8]);
        assert_eq!(
            scores[0],
            i64::from(i32::MIN) - 128 * 64 * (i64::from(i32::MAX) + 8 * 127)
        );
        p.hidden_bias.fill(i32::MIN);
        assert_eq!(p.logits(&[0; 8])[0], i64::from(i32::MIN));
    }

    #[test]
    fn contract_excludes_unbounded_or_invalid_contexts() {
        let mut p = zero();
        assert_eq!(prompt("az az az"), Some([1, 26, 0, 1, 26, 0, 1, 26]));
        for text in ["", "short", "12345678", "éééé", "UPPERCASE"] {
            p.prompts = vec![text.into()];
            assert!(p.validate().is_err());
        }
        p.prompts = vec!["abcdefgh".into(); 64];
        p.steps = 64;
        p.validate().unwrap();
        p.steps += 1;
        assert!(p.validate().is_err());
    }

    #[test]
    fn tied_logits_use_first_token_and_ignore_untrusted_feedback() {
        let p = zero();
        let mut data: Measurements = serde_json::from_value(json!({
            "source":"local_fixture", "observations":[
            {"history":0,"epoch":0,"prediction":{"context":[1,2,3,4,5,6,7,8],"token":0},
             "output":vec!["0".repeat(32);27],"reference":vec!["0".repeat(32);27]},
            {"history":0,"epoch":1,"prediction":{"context":[2,3,4,5,6,7,8,0],"token":0},
             "output":vec!["0".repeat(32);27],"reference":vec!["0".repeat(32);27]}
        ]}))
        .unwrap();
        assert_eq!(exit_code(&Replay::default().run(&p, &data)), 0);
        data.observations.as_mut().unwrap()[0]
            .prediction
            .as_mut()
            .unwrap()
            .token = 255;
        let mut replay = Replay::default();
        assert_eq!(exit_code(&replay.run(&p, &data)), 2);
        assert_eq!(replay.first.unwrap()["field"], "token");
        assert_eq!(replay.predictions, 2);
    }
}
