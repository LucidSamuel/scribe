//! D1 — extraction is a `cargo test`.
//!
//! ```ignore
//! use scribe_macros as scribe;
//!
//! scribe::extract!(spend_circuit, Fp, SpendCircuit);
//! scribe::extract!(spend_checked, Fp, SpendCircuit,
//!                  spec = "out0 = 0 ∨ out0 = 1");
//! ```
//!
//! Each invocation expands to a `#[test]` that runs `frontend-rust` over the
//! circuit and writes the extracted `CircuitIR` JSON to
//! `target/scribe/<name>.json`. Extraction becomes something that happens
//! automatically when the user runs the test suite they already have — no
//! new Cargo target, no config file, no separate extractor project.
//!
//! The test *fails* if extraction fails, which includes the extractor's
//! self-validation against ragu's own synthesis counts (locked decision 6):
//! a driver/metrics disagreement breaks the user's CI, not their trust.

/// Re-exported so the macro expansion resolves through `$crate` regardless of
/// what the user's crate imports.
pub use frontend_rust;

/// Resolve where `target/scribe/` lives: `$CARGO_TARGET_DIR` when set,
/// otherwise the nearest `target/` directory at or above the crate root
/// (covers workspace members, whose target dir is at the workspace root),
/// otherwise `<crate root>/target`.
pub fn scribe_out_dir(manifest_dir: &str) -> std::path::PathBuf {
    let target = match std::env::var_os("CARGO_TARGET_DIR") {
        Some(dir) => std::path::PathBuf::from(dir),
        None => {
            let mut probe = std::path::PathBuf::from(manifest_dir);
            loop {
                if probe.join("target").is_dir() {
                    break probe.join("target");
                }
                if !probe.pop() {
                    break std::path::Path::new(manifest_dir).join("target");
                }
            }
        }
    };
    target.join("scribe")
}

/// Write beside the destination so parallel extractions publish complete files
/// with one rename. A reader that already opened the old file can finish it.
#[doc(hidden)]
pub fn publish_json(path: &std::path::Path, json: &str) -> std::io::Result<()> {
    use std::io::Write;
    let dir = path.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "missing output directory")
    })?;
    std::fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    writeln!(file, "{json}")?;
    file.persist(path)?;
    Ok(())
}

/// Expand to a `#[test]` that extracts `$circuit` (over field `$field`) into
/// `target/scribe/<name>.json`.
///
/// - `$name` — the test's name; also the IR/JSON name with `_` → `-`.
/// - `$field` — the prime field to instantiate the circuit with (e.g. `Fp`).
/// - `$circuit` — an expression yielding the circuit value.
/// - `spec = $spec` (optional) — a raw Lean soundness proposition over the
///   IR's variable names, carried in the JSON for `scribe check` / `judge`.
#[macro_export]
macro_rules! extract {
    ($name:ident, $field:ty, $circuit:expr) => {
        $crate::extract!(
            $name,
            $field,
            $circuit,
            spec_opt = ::core::option::Option::None
        );
    };
    ($name:ident, $field:ty, $circuit:expr, spec = $spec:expr) => {
        $crate::extract!(
            $name,
            $field,
            $circuit,
            spec_opt = ::core::option::Option::Some(::std::string::String::from($spec))
        );
    };
    ($name:ident, $field:ty, $circuit:expr, spec_opt = $spec:expr) => {
        #[test]
        fn $name() {
            let circuit = $circuit;
            let opts = $crate::frontend_rust::ExtractOptions {
                name: ::core::stringify!($name).replace('_', "-"),
                soundness_spec: $spec,
                hypotheses: ::std::vec::Vec::new(),
                source: ::std::format!("{}:{} (scribe extract!)", ::core::file!(), ::core::line!()),
            };
            let ir = $crate::frontend_rust::extract_circuit::<$field, _>(&circuit, &opts)
                .unwrap_or_else(|e| ::core::panic!("scribe extract! failed: {e}"));
            let json = ir.to_json().expect("CircuitIR serializes");
            let dir = $crate::scribe_out_dir(::core::env!("CARGO_MANIFEST_DIR"));
            let path = dir.join(::core::concat!(::core::stringify!($name), ".json"));
            $crate::publish_json(&path, &json)
                .unwrap_or_else(|e| ::core::panic!("cannot write {}: {e}", path.display()));
            ::std::eprintln!("[scribe extract!] wrote {}", path.display());
        }
    };
}

#[cfg(test)]
mod tests {
    #[test]
    fn replacing_output_preserves_an_open_reader() {
        use std::io::Read;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("scribe/circuit.json");
        super::publish_json(&path, "[1]").unwrap();
        let mut reader = std::fs::File::open(&path).unwrap();
        super::publish_json(&path, "[2]").unwrap();

        let mut prior = String::new();
        reader.read_to_string(&mut prior).unwrap();
        assert_eq!(prior, "[1]\n");
        assert_eq!(std::fs::read_to_string(path).unwrap(), "[2]\n");
    }

    #[test]
    fn out_dir_finds_workspace_target() {
        // This crate lives in a workspace whose target/ is two levels up; the
        // resolver must find it rather than inventing crates/scribe-macros/target.
        let dir = super::scribe_out_dir(env!("CARGO_MANIFEST_DIR"));
        assert!(dir.ends_with("scribe"));
        let target = dir.parent().unwrap();
        assert!(target.is_dir(), "{} should exist", target.display());
        assert!(!target.starts_with(concat!(env!("CARGO_MANIFEST_DIR"), "/target")));
    }
}
