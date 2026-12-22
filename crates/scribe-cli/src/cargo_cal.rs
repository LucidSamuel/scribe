//! CLI surface for Rust Cargo test-suite mutation calibration (`scribe cargo`).
use clap::{Args, Subcommand};
use oracle_cargo::{
    calibrate, CargoCalibrationReport, CargoMutationCorpus, CargoOracle, RealCargoRunner,
};
use scribe_core::Outcome;
use std::{fs, path::PathBuf, time::Duration};

#[derive(Args)]
pub(crate) struct CargoArgs {
    #[command(subcommand)]
    command: CargoCommand,
}

#[derive(Subcommand)]
enum CargoCommand {
    /// Calibrate a Rust `cargo test` suite against a manifest of semantic/crypto mutants.
    ///
    /// Exit codes:
    ///   0 = clean discrimination (all harmful mutants caught, all safe controls accepted)
    ///   1 = incomplete (no escapes, but one or more mutants were undetermined or safe controls failed)
    ///   2 = ESCAPE ALARM (one or more harmful mutants passed `cargo test` green)
    ///   3 = infrastructure or input error
    Calibrate {
        /// Path to the Cargo project directory (contains `Cargo.toml`).
        #[arg(long)]
        project: PathBuf,
        /// Path to the mutant manifest JSON (`mutants.json`).
        #[arg(long)]
        manifest: PathBuf,
        /// Optional new output directory for `report.json`, `summary.txt`, and `report.html`.
        #[arg(long)]
        output: Option<PathBuf>,
        /// Optional path to the `cargo` binary (default: `$CARGO_BIN`, `$CARGO`, or `cargo` on `PATH`).
        #[arg(long)]
        cargo_bin: Option<PathBuf>,
        /// Optional test filter forwarded to `cargo test`.
        #[arg(long)]
        test_filter: Option<String>,
        /// Pass `--offline` to `cargo test` (no network access during calibration).
        #[arg(long)]
        offline: bool,
        /// Per-mutant `cargo test` timeout in seconds.
        #[arg(long, default_value_t = 120)]
        timeout_secs: u64,
    },
}

fn render_summary(report: &CargoCalibrationReport) -> String {
    let d = &report.discrimination;
    let mut out = format!(
        "Scribe Cargo Calibration — corpus {}\n\n\
         Negatives caught: {}/{}\n\
         Positives accepted: {}/{}\n",
        report.corpus_version,
        d.negatives_caught,
        d.negatives_total,
        d.positives_accepted,
        d.positives_total
    );
    if d.has_escapes() {
        let escaped: Vec<&str> = d.escaped.iter().map(|id| id.0.as_str()).collect();
        out.push_str(&format!(
            "ESCAPE ALARM: harmful mutant(s) passed `cargo test` green: {}\n",
            escaped.join(", ")
        ));
    } else {
        out.push_str("Escaped negatives: 0\n");
    }
    out.push('\n');
    for case in &report.cases {
        let role = if case.expected_harmful {
            "harmful"
        } else {
            "safe"
        };
        let status = match (case.expected_harmful, case.verdict.outcome()) {
            (true, Outcome::Accept(_)) => "ESCAPE_ALARM",
            (true, Outcome::Reject(_)) => "CAUGHT",
            (false, Outcome::Accept(_)) => "ACCEPTED",
            (false, Outcome::Reject(_)) => "FALSE_REJECT",
            (_, Outcome::Undetermined(_)) => "UNDETERMINED",
        };
        let summary = match case.verdict.outcome() {
            Outcome::Accept(e) => e.summary.as_str(),
            Outcome::Reject(d) => d.summary.as_str(),
            Outcome::Undetermined(r) => r.summary.as_str(),
        };
        out.push_str(&format!(
            "  [{status}] {} ({role}, {} ms): {}\n    {summary}\n",
            case.id, case.elapsed_ms, case.description
        ));
    }
    out
}

fn exit_code(report: &CargoCalibrationReport) -> i32 {
    let d = &report.discrimination;
    if d.has_escapes() {
        return 2;
    }
    if d.negatives_total > 0
        && d.negatives_caught == d.negatives_total
        && d.positives_accepted == d.positives_total
    {
        0
    } else {
        1
    }
}

pub(crate) fn run(args: CargoArgs) -> i32 {
    let CargoCommand::Calibrate {
        project,
        manifest,
        output,
        cargo_bin,
        test_filter,
        offline,
        timeout_secs,
    } = args.command;
    if timeout_secs == 0 {
        eprintln!("Cargo calibration error: --timeout-secs must be positive");
        return 3;
    }
    if let Some(filter) = &test_filter {
        if filter.trim().starts_with('-') {
            eprintln!("Cargo calibration error: --test-filter must not start with '-'");
            return 3;
        }
    }
    let corpus = match CargoMutationCorpus::load(&project, &manifest) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Cargo calibration error: {e}");
            return 3;
        }
    };
    if let Some(dir) = &output {
        if let Err(e) = fs::create_dir(dir) {
            eprintln!(
                "Cargo calibration error: create new output directory {}: {e}",
                dir.display()
            );
            return 3;
        }
    }
    let runner = match cargo_bin {
        Some(bin) => RealCargoRunner::new(bin),
        None => RealCargoRunner::discover(),
    };
    let mut oracle = CargoOracle::new(runner)
        .with_timeout(Duration::from_secs(timeout_secs))
        .with_offline(offline);
    if let Some(filter) = test_filter {
        oracle = oracle.with_test_filter(filter);
    }
    let report = calibrate(&oracle, &corpus);
    let summary = render_summary(&report);
    if let Some(dir) = &output {
        let write_result = (|| -> Result<(), String> {
            fs::write(
                dir.join("report.json"),
                serde_json::to_vec_pretty(&report).map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
            fs::write(dir.join("summary.txt"), &summary).map_err(|e| e.to_string())?;
            fs::write(
                dir.join("report.html"),
                crate::butterfly_report::render_cargo(&report),
            )
            .map_err(|e| e.to_string())?;
            Ok(())
        })();
        if let Err(e) = write_result {
            eprintln!("Cargo calibration error: write report: {e}");
            return 3;
        }
        print!("{summary}");
        println!(
            "Evidence: {}\nOpen report: {}",
            dir.display(),
            dir.join("report.html").display()
        );
    } else {
        print!("{summary}");
    }
    exit_code(&report)
}
