//! A manifest fixes the order and dimensions independently of the input.
//! Each row binds both vectors and any per-epoch measurements to one ID.
use super::{reject, Outcome};
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Population {
    first_history: u64,
    histories: u64,
    first_epoch: u64,
    epochs_per_history: u64,
    words_per_epoch: u64,
    encoding: Encoding,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Encoding {
    U128HexBe,
    I128HexBe,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Observation {
    pub history: u64,
    pub epoch: u64,
    pub output: Vec<String>,
    pub trace: Option<super::reservation::Trace>,
    pub reference: Vec<String>,
    pub prediction: Option<super::worker::Prediction>,
    pub oracle_match: Option<bool>,
    pub host_ns: Option<u64>,
}

pub(super) struct Bound {
    pub encoding: &'static str,
    pub words: u64,
    pub mismatches: u64,
}

impl Population {
    pub(super) fn worker_shape(&self, histories: u64, steps: u64) -> bool {
        self.first_history == 0
            && self.first_epoch == 0
            && self.histories == histories
            && self.epochs_per_history == steps
            && self.words_per_epoch == 27
            && matches!(self.encoding, Encoding::I128HexBe)
    }

    pub fn validate(&self) -> Result<(), String> {
        let rows = self
            .histories
            .checked_mul(self.epochs_per_history)
            .ok_or("population size overflow")?;
        if rows == 0
            || self.words_per_epoch == 0
            || self.first_history.checked_add(self.histories - 1).is_none()
            || self.first_epoch.checked_add(rows - 1).is_none()
            || rows.checked_mul(self.words_per_epoch).is_none()
        {
            return Err("population dimensions must be positive and fit u64".into());
        }
        Ok(())
    }

    // Called after validate. Never allocate from declared dimensions.
    pub fn bind(&self, rows: &[Observation]) -> Result<Bound, Outcome> {
        let count = self.histories * self.epochs_per_history;
        if rows.len() as u64 != count {
            return Err(reject(
                "observation count differs from the declared population",
            ));
        }
        let mut mismatches = 0;
        for (i, row) in rows.iter().enumerate() {
            if row.history != self.first_history + i as u64 / self.epochs_per_history
                || row.epoch != self.first_epoch + i as u64
            {
                return Err(reject(
                    "unexpected history or epoch ID in observation order",
                ));
            }
            if row.output.len() as u64 != self.words_per_epoch
                || row.reference.len() as u64 != self.words_per_epoch
            {
                return Err(reject("vector length differs from words_per_epoch"));
            }
            for (output, reference) in row.output.iter().zip(&row.reference) {
                // Equality of canonical bit strings is exact for unsigned and
                // two's-complement signed words. No floating-point conversion.
                for word in [output, reference] {
                    if word.len() != 32
                        || !word.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                    {
                        return Err(reject("expected 32 lowercase hexadecimal digits per word"));
                    }
                }
                mismatches += u64::from(output != reference);
            }
        }
        Ok(Bound {
            encoding: match self.encoding {
                Encoding::U128HexBe => "u128_hex_be",
                Encoding::I128HexBe => "i128_hex_be",
            },
            words: count * self.words_per_epoch,
            mismatches,
        })
    }
}
