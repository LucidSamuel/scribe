//! Orchestration logic for `scribe demo`, `scribe judge`, and `scribe refute`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process;

use proof_pilot::backend::make_backend;
use proof_pilot::journal::SessionJournal;
use proof_pilot::notes::{render_notes_styled, NotesStyle};
use proof_pilot::session::{self, SessionConfig, SessionResult};

use crate::cache;
use crate::citations::SourceCitations;
use crate::demo_cmd::DemoArgs;
use crate::judge_cmd::JudgeArgs;
use crate::refute_cmd::RefuteArgs;
use crate::verdict;

// ── Default paths / environment ──────────────────────────────────────────────

const FALLBACK_SYSTEM_PROMPT: &str = "prompts/lean-prover.md";
const REFUTER_PROMPT_FILE: &str = "lean-refuter.md";

/// Resolve the system prompt path:
/// 1. Explicit `--system-prompt <file>` flag.
/// 2. `$SCRIBE_PROMPTS_DIR/lean-prover.md` environment variable.
/// 3. `prompts/lean-prover.md` relative to CWD.
fn resolve_system_prompt(explicit: Option<&str>) -> Option<String> {
    resolve_system_prompt_from(explicit, std::env::var("SCRIBE_PROMPTS_DIR").ok())
}

/// Same precedence for the adversarial refuter prompt (`lean-refuter.md`).
fn resolve_refuter_prompt(explicit: Option<&str>) -> Option<String> {
    resolve_prompt_from(
        explicit,
        std::env::var("SCRIBE_PROMPTS_DIR").ok(),
        REFUTER_PROMPT_FILE,
        "prompts/lean-refuter.md",
    )
}

/// Pure resolution split out of `resolve_system_prompt` so it can be unit
/// tested without mutating the process environment (which races under the
/// parallel test runner).
fn resolve_system_prompt_from(
    explicit: Option<&str>,
    prompts_dir: Option<String>,
) -> Option<String> {
    resolve_prompt_from(
        explicit,
        prompts_dir,
        "lean-prover.md",
        FALLBACK_SYSTEM_PROMPT,
    )
}

fn resolve_prompt_from(
    explicit: Option<&str>,
    prompts_dir: Option<String>,
    filename: &str,
    fallback: &str,
) -> Option<String> {
    if let Some(path) = explicit {
        return Some(path.to_string());
    }
    if let Some(dir) = prompts_dir {
        let path = format!("{dir}/{filename}");
        if Path::new(&path).exists() {
            return Some(path);
        }
    }
    Some(fallback.to_string())
}

/// Resolve the lake dir: explicit `--lake-dir` → `$LAKE_DIR` → `lean`.
pub(crate) fn resolve_lake_dir(explicit: Option<&str>) -> String {
    resolve_dir(explicit, std::env::var("LAKE_DIR").ok(), "lean")
}

/// Same precedence for commands that accept native filesystem paths.
pub(crate) fn resolve_lake_path(explicit: Option<PathBuf>) -> PathBuf {
    explicit
        .or_else(|| std::env::var_os("LAKE_DIR").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("lean"))
}

/// Resolve the bundled examples dir (for `demo --live` assets):
/// `$SCRIBE_EXAMPLES_DIR` (set to /opt/scribe/examples in the Docker image)
/// → `examples` relative to CWD (the repo root).
fn resolve_examples_dir() -> String {
    resolve_dir(None, std::env::var("SCRIBE_EXAMPLES_DIR").ok(), "examples")
}

/// Pure precedence resolver: explicit flag → environment value → default.
/// Kept free of global state so unit tests need not mutate the process env.
fn resolve_dir(explicit: Option<&str>, env: Option<String>, default: &str) -> String {
    explicit
        .map(str::to_string)
        .or(env)
        .unwrap_or_else(|| default.to_string())
}

/// scribe's notes style: point each guidance pattern at the proven gadgets in
/// `lean/ZkGadgets/` (the worked-example corpus proof-pilot's generic guidance
/// deliberately does not know about).
fn scribe_notes_style() -> NotesStyle {
    let mut style = NotesStyle::default();
    let cites = [
        (
            "linarith_zmod",
            "See `lean/ZkGadgets/RangeCheck.lean` for a worked example that uses \
             `linear_combination` to close ZMod goals.",
        ),
        (
            "zero_divisor",
            "See `lean/ZkGadgets/HalvaRangeCheck.lean` for the full pattern.",
        ),
        (
            "zmod_unsolved",
            "See `lean/ZkGadgets/RangeCheck.lean` (the `hcast` block) for an example \
             of coercing natural-number bits into `ZMod p`.",
        ),
        (
            "fin_sums",
            "See `lean/ZkGadgets/RangeCheck.lean` (the `hlt` block) for a complete \
             worked example.",
        ),
        (
            "unsolved_generic",
            "See `lean/ZkGadgets/RangeCheck.lean` for worked patterns.",
        ),
    ];
    for (key, text) in cites {
        style.citations.insert(key.to_string(), text.to_string());
    }
    style.reference_library = Some(
        "The proven gadgets in `lean/ZkGadgets/` are your reference library — \
         `RangeCheck.lean`, `ConditionalSelect.lean`, `PoseidonSbox.lean`, \
         `NonzeroCheck.lean`, `EdwardsAddition.lean`."
            .to_string(),
    );
    style
}

/// Render session notes with optional source-constraint citations.
fn write_notes_with_extra(journal: &SessionJournal, path: &str, extra: Option<String>) {
    let mut md = render_notes_styled(journal, &scribe_notes_style());
    if let Some(extra) = extra {
        md.push_str(&extra);
    }
    match fs::write(path, md) {
        Ok(()) => eprintln!("[scribe] notes written to: {path}"),
        Err(e) => eprintln!("[scribe] warning: could not write notes: {e}"),
    }
}

fn handle_session_result(result: SessionResult, lean_file: &str) {
    match result {
        SessionResult::Proven { iterations } => {
            if iterations == 0 {
                eprintln!("[scribe] already proven (no LLM iterations needed)");
            } else {
                eprintln!("[scribe] proof complete in {iterations} iteration(s)");
            }
            println!("PROVEN: {lean_file}");
            println!(
                "{}",
                verdict::accept_line(&format!("kernel-accepted proof at {lean_file}"))
            );
        }
        SessionResult::Exhausted {
            iterations,
            last_error,
        } => {
            eprintln!("[scribe] gave up after {iterations} iteration(s)");
            eprintln!("last build error:\n{last_error}");
            println!(
                "{}",
                verdict::undetermined_line(&format!(
                    "no kernel-accepted proof within {iterations} iteration(s) for {lean_file}"
                ))
            );
            process::exit(1);
        }
        SessionResult::Failed(msg) => {
            eprintln!("[scribe] fatal error: {msg}");
            process::exit(2);
        }
    }
}

// ── scribe demo ──────────────────────────────────────────────────────────────

/// Bundled range-check IR snippet for the dry-run demo.
/// This is from examples/range-check/gadget.toml (8-bit variant).
const DEMO_GADGET_DESCRIPTION: &str =
    "// proving an 8-bit range check: every witness bit is constrained to {0,1} \
     and they recompose the input value";

const DEMO_IR_SNIPPET: &str = r#"# gadget.toml (range-check-8bit)
name = "range-check-8bit"
soundness_spec = "ZMod.val x < 256"

[[hypotheses]]
name = "hp"
lean_type = "p > 256"

[[constraints]]
label = "bit_0"
terms = [{ coeff = "1", vars = [1, 1] }, { coeff = "-1", vars = [1] }]
# ... (8 boolean bit constraints + 1 decomposition constraint)"#;

const DEMO_SCAFFOLD_SNIPPET: &str = r#"-- Generated Lean 4 scaffold (lean-emit → sorry stub)
theorem range_check_8bit_sound
    (x b0 b1 b2 b3 b4 b5 b6 b7 : ZMod p)
    (hp : p > 256)
    (h_bit_0 : b0 * b0 - b0 = 0)
    -- ... h_bit_1 through h_bit_7, one per wire
    (h_decomposition : b0 + 2 * b1 + 4 * b2 + ⋯ + 128 * b7 - x = 0) :
    ZMod.val x < 256 := by
  sorry  -- ← proof-pilot will fill this in

#audit_axioms range_check_8bit_sound  -- fails the build until the proof is real"#;

const DEMO_PROOF_LOOP_SNIPPET: &str = r#"-- proof-pilot loop (iteration 1/10) → backend: claude-cli
-- Lean LSP feedback:  unsolved goal  ⊢ ZMod.val x < 256
-- Tactic probe: `ring` — no progress; `norm_num` — no progress
-- LLM response: extracted proof body via bit-bound case analysis + omega
-- patch applied: OK  →  lake build: SUCCESS (0 errors, 0 sorry)"#;

const DEMO_KERNEL_SNIPPET: &str = r#"-- Lean kernel check (lake build + lake env lean ZkGadgets/RangeCheck.lean)
-- Result: ✓  no errors, no sorry, #audit_axioms: only propext/Classical.choice/Quot.sound"#;

const DEMO_STAGE_LABELS: [&str; 4] = [
    "Stage 1: IR → scaffold",
    "Stage 2: sorry-stub Lean",
    "Stage 3: proof loop (LLM + lake build feedback)",
    "Stage 4: kernel-checked proof",
];

// ── scribe refute ────────────────────────────────────────────────────────────

/// Verdict engine C4: adversarially attack a gadget's spec. Emits the negated
/// soundness statement at a concrete small prime and runs an LLM loop that
/// hunts for a kernel-checked counterexample.
///
/// Exit codes: 2 = REFUTED (counterexample found — that is the alarm),
/// 0 = SURVIVED (budget exhausted without one), 1 = infrastructure error.
pub fn run_refute(args: RefuteArgs) {
    let gadget = circuit_ir::load_toml_file(Path::new(&args.gadget)).unwrap_or_else(|e| {
        eprintln!("error: cannot load gadget {}: {e}", args.gadget);
        process::exit(1);
    });

    let prime = args
        .prime
        .unwrap_or_else(|| lean_emit::refutation_prime(&gadget, 5));
    let scaffold = lean_emit::emit_refutation(&gadget, prime).unwrap_or_else(|e| {
        eprintln!("error: cannot emit refutation scaffold: {e}");
        process::exit(1);
    });

    let lake_dir = resolve_lake_dir(args.lake_dir.as_deref());
    let scratch_nonce = unique_scratch_nonce();
    let out_path = args.output.clone().unwrap_or_else(|| {
        let sanitized: String = gadget
            .name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        format!("{lake_dir}/ZkGadgets/Bench/Refute{sanitized}_{scratch_nonce}.lean")
    });
    if let Some(parent) = Path::new(&out_path).parent() {
        let _ = fs::create_dir_all(parent);
    }
    fs::write(&out_path, &scaffold).unwrap_or_else(|e| {
        eprintln!("error: cannot write {out_path}: {e}");
        process::exit(1);
    });
    eprintln!("[scribe] refutation target written: {out_path} (p = {prime})");

    if args.scaffold_only {
        println!("SCAFFOLD: {out_path}");
        return;
    }

    let system_prompt_path = resolve_refuter_prompt(args.system_prompt.as_deref());
    let system_prompt = system_prompt_path.map(|path| {
        fs::read_to_string(&path).unwrap_or_else(|e| {
            eprintln!("error: cannot read system prompt {path}: {e}");
            process::exit(1);
        })
    });

    let backend = make_backend(
        &args.backend,
        args.model.clone(),
        args.api_key.clone(),
        args.base_url.clone(),
    )
    .unwrap_or_else(|e| {
        eprintln!("error: {e}");
        process::exit(1);
    });
    eprintln!("[scribe] refuter backend: {}", backend.name());

    let config = SessionConfig {
        lean_file: out_path.clone(),
        lake_dir: lake_dir.clone(),
        max_iterations: args.max_iters,
        system_prompt,
        transcript: args.transcript.clone(),
        use_lsp: false,
        samples_per_iter: args.samples_per_iter,
    };

    let (result, _journal) = session::run(&config, backend.as_ref());

    match result {
        SessionResult::Proven { iterations } => {
            if let Err(why) = bind_and_audit_possibly_external(
                &gadget,
                &out_path,
                &lake_dir,
                crate::check::BindTarget::Refutation { prime },
            ) {
                eprintln!(
                    "[scribe] error: refusing unverified refutation — binding probe failed: {why}"
                );
                process::exit(1);
            }
            eprintln!(
                "[scribe] ⚠ REFUTED in {iterations} iteration(s): a kernel-checked \
                 counterexample exists at p = {prime}"
            );
            eprintln!(
                "[scribe] the circuit is under-constrained (or the spec is wrong); \
                 the counterexample is in the proof of {out_path}"
            );
            println!("REFUTED: {out_path}");
            println!(
                "{}",
                verdict::reject_line(&format!(
                    "kernel-checked counterexample at {out_path} (p = {prime})"
                ))
            );
            process::exit(2);
        }
        SessionResult::Exhausted { iterations, .. } => {
            eprintln!(
                "[scribe] SURVIVED: no refutation found in {iterations} iteration(s) \
                 at p = {prime} (evidence, not proof, of soundness)"
            );
            println!("SURVIVED: {}", args.gadget);
            println!(
                "{}",
                verdict::undetermined_line(&format!(
                    "spec survived {iterations} refutation attempt(s) at p = {prime} — \
                     evidence, not proof"
                ))
            );
        }
        SessionResult::Failed(msg) => {
            eprintln!("[scribe] fatal error: {msg}");
            process::exit(1);
        }
    }
}

// ── scribe judge ─────────────────────────────────────────────────────────────

/// Judge exit codes — stable and documented so third parties can script
/// `scribe judge` in their own CI: 0 SOUND, 1 UNDETERMINED, 2 UNSOUND,
/// 3 infrastructure error.
const EXIT_SOUND: i32 = 0;
const EXIT_UNDETERMINED: i32 = 1;
const EXIT_UNSOUND: i32 = 2;
const EXIT_INFRA: i32 = 3;

static SCRATCH_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn unique_scratch_nonce() -> String {
    let seq = SCRATCH_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{}_{seq}_{nanos}", process::id())
}

/// Run `check::bind_and_audit` even when a user passed `-o <path>` outside
/// `lake_dir` by staging an ephemeral copy inside `ZkGadgets/Bench/` and
/// removing it immediately after verification.
fn bind_and_audit_possibly_external(
    ir: &circuit_ir::CircuitIR,
    artifact: &str,
    lake_dir: &str,
    target: crate::check::BindTarget,
) -> Result<cache::AuditReport, String> {
    let art_canon = Path::new(artifact)
        .canonicalize()
        .map_err(|e| format!("cannot resolve {artifact}: {e}"))?;
    let lake_canon = Path::new(lake_dir)
        .canonicalize()
        .map_err(|e| format!("cannot resolve lake dir {lake_dir}: {e}"))?;
    if art_canon.starts_with(&lake_canon) {
        return crate::check::bind_and_audit(ir, artifact, lake_dir, target);
    }
    let staged = lake_canon.join(format!(
        "ZkGadgets/Bench/RefuteStage_{}.lean",
        unique_scratch_nonce()
    ));
    if let Some(parent) = staged.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("cannot create staging dir: {e}"))?;
    }
    let bytes = fs::read(&art_canon).map_err(|e| format!("cannot read {artifact}: {e}"))?;
    fs::write(&staged, bytes).map_err(|e| format!("cannot stage refutation artifact: {e}"))?;
    let res = crate::check::bind_and_audit(
        ir,
        staged.to_str().ok_or("non-UTF8 staged path")?,
        lake_dir,
        target,
    );
    let _ = fs::remove_file(&staged);
    res
}

/// Publish verified evidence outside ignored scratch space. Content-addressed
/// names keep a later run from overwriting a proof already referenced by a cache
/// record. Callers use `bind_and_persist_judge_evidence` so `scratch` is kernel-
/// verified before being published here.
#[cfg(test)]
fn persist_judge_evidence(
    lake_dir: &str,
    scratch: &str,
    fingerprint: &str,
    verdict: cache::CachedVerdict,
) -> std::io::Result<String> {
    let bytes = fs::read(scratch)?;
    persist_judge_evidence_bytes(lake_dir, &bytes, fingerprint, verdict)
}

fn persist_judge_evidence_bytes(
    lake_dir: &str,
    bytes: &[u8],
    fingerprint: &str,
    verdict: cache::CachedVerdict,
) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    let digest = format!("{:x}", Sha256::digest(bytes));
    let kind = match verdict {
        cache::CachedVerdict::Sound => "Prove",
        cache::CachedVerdict::Unsound => "Refute",
    };
    let dir = Path::new(lake_dir).join("ZkGadgets/Evidence");
    fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{kind}{fingerprint}_{digest}.lean"));
    fs::write(&path, bytes)?;
    Ok(path.to_string_lossy().into_owned())
}

/// Verify statement binding and `#audit_axioms` on `scratch` BEFORE publishing
/// the exact verified bytes into `ZkGadgets/Evidence/`. Rejects any concurrent
/// modification of `scratch` during binding (TOCTOU guard) and leaves `Evidence/`
/// untouched on failure.
fn bind_and_persist_judge_evidence<F>(
    lake_dir: &str,
    scratch: &str,
    fingerprint: &str,
    verdict: cache::CachedVerdict,
    bind_fn: F,
) -> Result<(String, cache::AuditReport), String>
where
    F: FnOnce(&str) -> Result<cache::AuditReport, String>,
{
    let before = fs::read(scratch).map_err(|e| format!("cannot read scratch artifact: {e}"))?;
    let audits = bind_fn(scratch).map_err(|why| format!("binding probe failed: {why}"))?;
    let after = fs::read(scratch).map_err(|e| format!("cannot re-read scratch artifact: {e}"))?;
    if before != after {
        return Err("scratch artifact changed during binding probe (TOCTOU)".into());
    }
    let persisted = persist_judge_evidence_bytes(lake_dir, &after, fingerprint, verdict)
        .map_err(|e| format!("cannot preserve verified evidence: {e}"))?;
    Ok((persisted, audits))
}

/// Prove AND attack: the dual-sided verdict.
///
/// Prover first — a kernel-accepted proof settles the question (no
/// counterexample can exist), and sound gadgets usually prove in an iteration
/// or two, so this order minimizes expected cost. Only when proving exhausts
/// its budget does the adversarial refuter run.
pub fn run_judge(args: JudgeArgs) {
    // Same loader as `scribe check` — the two commands must agree on
    // provenance stamping or their fingerprints diverge and the cache never
    // hits across them.
    let gadget = crate::check::load_ir(&args.gadget).unwrap_or_else(|e| {
        eprintln!("error: cannot load gadget {}: {e}", args.gadget);
        process::exit(EXIT_INFRA);
    });

    let lake_dir = resolve_lake_dir(args.lake_dir.as_deref());

    // ── Fingerprint cache (D4): an unchanged circuit re-uses its committed
    // kernel-checked artifact and never calls a model. A hit requires the
    // artifact AND the proof environment to match record time. ──────────────
    let fp = cache::fingerprint(&gadget);
    let cache_dir = cache::default_dir();
    if !args.no_cache {
        if let Some(rec) = cache::lookup(&cache_dir, &fp) {
            match cache::verify_hit(&rec, &lake_dir) {
                Ok(()) => {
                    eprintln!(
                        "[scribe judge] cache HIT {} → {} (kernel-checked, recorded by {})",
                        cache::short(&fp),
                        rec.artifact,
                        rec.recorded_by
                    );
                    eprintln!(
                        "[scribe judge] no model called — pass --no-cache to re-judge from scratch"
                    );
                    match rec.verdict {
                        cache::CachedVerdict::Sound => {
                            println!("SOUND: {}", rec.artifact);
                            println!(
                                "{}",
                                verdict::accept_line(&format!(
                                    "kernel-accepted proof at {} (cache hit {})",
                                    rec.artifact,
                                    cache::short(&fp)
                                ))
                            );
                            process::exit(EXIT_SOUND);
                        }
                        cache::CachedVerdict::Unsound => {
                            println!("UNSOUND: {}", rec.artifact);
                            println!(
                                "{}",
                                verdict::reject_line(&format!(
                                    "kernel-checked counterexample at {} (cache hit {})",
                                    rec.artifact,
                                    cache::short(&fp)
                                ))
                            );
                            process::exit(EXIT_UNSOUND);
                        }
                    }
                }
                Err(why) => eprintln!("[scribe judge] ignoring cache record: {why}"),
            }
        }
    }

    let sanitized: String = gadget
        .name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let backend = make_backend(
        &args.backend,
        args.model.clone(),
        args.api_key.clone(),
        args.base_url.clone(),
    )
    .unwrap_or_else(|e| {
        eprintln!("error: {e}");
        process::exit(EXIT_INFRA);
    });
    eprintln!("[scribe judge] backend: {}", backend.name());

    let read_prompt = |path: Option<String>| -> Option<String> {
        path.map(|p| {
            fs::read_to_string(&p).unwrap_or_else(|e| {
                eprintln!("error: cannot read system prompt {p}: {e}");
                process::exit(EXIT_INFRA);
            })
        })
    };

    // ── Phase 1: prove ───────────────────────────────────────────────────────
    let prove_scaffold = lean_emit::emit_lean(&gadget).unwrap_or_else(|e| {
        eprintln!("error: cannot emit prover scaffold: {e}");
        process::exit(EXIT_INFRA);
    });
    let judge_nonce = unique_scratch_nonce();
    let prove_path = format!("{lake_dir}/ZkGadgets/Bench/Judge{sanitized}_{judge_nonce}.lean");
    if let Some(parent) = Path::new(&prove_path).parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Err(e) = fs::write(&prove_path, &prove_scaffold) {
        eprintln!("error: cannot write {prove_path}: {e}");
        process::exit(EXIT_INFRA);
    }
    eprintln!(
        "[scribe judge] phase 1/2 — prove ({} iterations max): {prove_path}",
        args.prove_iters
    );

    let prove_config = SessionConfig {
        lean_file: prove_path.clone(),
        lake_dir: lake_dir.clone(),
        max_iterations: args.prove_iters,
        system_prompt: read_prompt(resolve_system_prompt(None)),
        transcript: None,
        use_lsp: false,
        samples_per_iter: args.samples_per_iter,
    };
    let (prove_result, prove_journal) = session::run(&prove_config, backend.as_ref());
    match prove_result {
        SessionResult::Proven { iterations } => {
            eprintln!("[scribe judge] kernel accepted a proof in {iterations} iteration(s)");
            // Fail closed: verify statement binding and `#audit_axioms` on the
            // artifact BEFORE persisting evidence or emitting SOUND.
            let (prove_path, audits) = bind_and_persist_judge_evidence(
                &lake_dir,
                &prove_path,
                &fp,
                cache::CachedVerdict::Sound,
                |artifact| {
                    crate::check::bind_and_audit(
                        &gadget,
                        artifact,
                        &lake_dir,
                        crate::check::BindTarget::Soundness,
                    )
                },
            )
            .unwrap_or_else(|why| {
                eprintln!("[scribe judge] error: refusing unverified SOUND verdict — {why}");
                process::exit(EXIT_INFRA);
            });
            match cache::record_verdict(
                &cache_dir,
                &gadget,
                cache::CachedVerdict::Sound,
                &prove_path,
                "judge",
                &lake_dir,
                None,
                audits,
            ) {
                Ok(_) => eprintln!(
                    "[scribe judge] verdict cached ({}) — commit {prove_path}; it is the evidence",
                    cache::short(&fp)
                ),
                Err(e) => eprintln!("[scribe judge] warning: could not cache verdict: {e}"),
            }
            println!("SOUND: {prove_path}");
            println!(
                "{}",
                verdict::accept_line(&format!("kernel-accepted proof at {prove_path}"))
            );
            process::exit(EXIT_SOUND);
        }
        SessionResult::Failed(msg) => {
            eprintln!("[scribe judge] fatal error in prove phase: {msg}");
            process::exit(EXIT_INFRA);
        }
        SessionResult::Exhausted {
            iterations,
            ref last_error,
        } => {
            eprintln!(
                "[scribe judge] no proof in {iterations} iteration(s) — \
                 escalating to the refuter"
            );
            // D2: translate the stall out of Lean vocabulary. Which circuit
            // constraints do the failing hypotheses correspond to?
            let cites = SourceCitations::from_ir(&gadget, &args.gadget);
            if let Some(report) = cites.render_terminal(last_error) {
                eprintln!("[scribe judge] {report}");
            }
            write_notes_with_extra(
                &prove_journal,
                &format!("{prove_path}.notes.md"),
                cites.render_markdown(last_error),
            );
        }
    }

    // ── Phase 2: refute ──────────────────────────────────────────────────────
    let prime = args
        .prime
        .unwrap_or_else(|| lean_emit::refutation_prime(&gadget, 5));
    let refute_scaffold = lean_emit::emit_refutation(&gadget, prime).unwrap_or_else(|e| {
        eprintln!("error: cannot emit refutation scaffold: {e}");
        process::exit(EXIT_INFRA);
    });
    let refute_nonce = unique_scratch_nonce();
    let refute_path = format!("{lake_dir}/ZkGadgets/Bench/Refute{sanitized}_{refute_nonce}.lean");
    if let Err(e) = fs::write(&refute_path, &refute_scaffold) {
        eprintln!("error: cannot write {refute_path}: {e}");
        process::exit(EXIT_INFRA);
    }
    eprintln!(
        "[scribe judge] phase 2/2 — refute at p = {prime} ({} iterations max): {refute_path}",
        args.refute_iters
    );

    let refute_config = SessionConfig {
        lean_file: refute_path.clone(),
        lake_dir: lake_dir.clone(),
        max_iterations: args.refute_iters,
        system_prompt: read_prompt(resolve_refuter_prompt(None)),
        transcript: None,
        use_lsp: false,
        samples_per_iter: args.samples_per_iter,
    };
    match session::run(&refute_config, backend.as_ref()).0 {
        SessionResult::Proven { iterations } => {
            eprintln!(
                "[scribe judge] ⚠ kernel-checked counterexample found in {iterations} \
                 iteration(s) at p = {prime}"
            );
            // Fail closed: verify statement binding and `#audit_axioms` on the
            // refutation BEFORE persisting evidence or emitting UNSOUND.
            let (refute_path, audits) = bind_and_persist_judge_evidence(
                &lake_dir,
                &refute_path,
                &fp,
                cache::CachedVerdict::Unsound,
                |artifact| {
                    crate::check::bind_and_audit(
                        &gadget,
                        artifact,
                        &lake_dir,
                        crate::check::BindTarget::Refutation { prime },
                    )
                },
            )
            .unwrap_or_else(|why| {
                eprintln!("[scribe judge] error: refusing unverified UNSOUND verdict — {why}");
                process::exit(EXIT_INFRA);
            });
            match cache::record_verdict(
                &cache_dir,
                &gadget,
                cache::CachedVerdict::Unsound,
                &refute_path,
                "judge",
                &lake_dir,
                Some(prime),
                audits,
            ) {
                Ok(_) => eprintln!(
                    "[scribe judge] verdict cached ({}) — commit {refute_path}; it is the evidence",
                    cache::short(&fp)
                ),
                Err(e) => eprintln!("[scribe judge] warning: could not cache verdict: {e}"),
            }
            println!("UNSOUND: {refute_path}");
            println!(
                "{}",
                verdict::reject_line(&format!(
                    "kernel-checked counterexample at {refute_path} (p = {prime})"
                ))
            );
            process::exit(EXIT_UNSOUND);
        }
        SessionResult::Failed(msg) => {
            eprintln!("[scribe judge] fatal error in refute phase: {msg}");
            process::exit(EXIT_INFRA);
        }
        SessionResult::Exhausted { .. } => {
            eprintln!(
                "[scribe judge] no proof and no refutation within budget — \
                 the spec's status is genuinely open at these budgets"
            );
            println!("UNDETERMINED: {}", args.gadget);
            println!(
                "{}",
                verdict::undetermined_line(&format!(
                    "neither proof ({} iters) nor refutation ({} iters) within budget",
                    args.prove_iters, args.refute_iters
                ))
            );
            process::exit(EXIT_UNDETERMINED);
        }
    }
}

pub fn run_demo(args: DemoArgs) {
    let lake_dir = resolve_lake_dir(args.lake_dir.as_deref());

    if args.verify {
        run_demo_verify(&lake_dir);
    } else if args.live {
        run_demo_live(&args, &lake_dir);
    } else {
        run_demo_dryrun();
    }
}

/// Default demo tier: dry-run, no Lean / API key required.
fn run_demo_dryrun() {
    println!("scribe demo — range-check pipeline walkthrough");
    println!("{}", "=".repeat(60));
    println!();
    println!("{DEMO_GADGET_DESCRIPTION}");
    println!();

    println!("{}:", DEMO_STAGE_LABELS[0]);
    println!("{DEMO_IR_SNIPPET}");
    println!();

    println!("{}:", DEMO_STAGE_LABELS[1]);
    println!("{DEMO_SCAFFOLD_SNIPPET}");
    println!();

    println!("{}:", DEMO_STAGE_LABELS[2]);
    println!("{DEMO_PROOF_LOOP_SNIPPET}");
    println!();

    println!("{}:", DEMO_STAGE_LABELS[3]);
    println!("{DEMO_KERNEL_SNIPPET}");
    println!();

    println!("{}", "=".repeat(60));
    println!("To verify the pre-computed proof:  scribe demo --verify  (needs Lean)");
    println!("To run the live LLM loop:          scribe demo --live    (needs Lean + API key)");
}

/// --verify tier: run `lake build` on the pre-computed RangeCheck.lean.
fn run_demo_verify(lake_dir: &str) {
    let lean_file = format!("{lake_dir}/ZkGadgets/RangeCheck.lean");

    eprintln!("[scribe demo --verify] checking {lean_file}");

    // Delegate to proof_pilot's lake runner.
    use proof_pilot::lean_runner::run_lake_build_for_file;

    let lake_path = Path::new(lake_dir);
    let lean_path = Path::new(&lean_file);

    let result = run_lake_build_for_file(lake_path, lean_path).unwrap_or_else(|e| {
        eprintln!("error: lake build failed: {e}");
        process::exit(1);
    });

    if result.success {
        println!("[scribe demo --verify] PASSED: {lean_file} is kernel-checked");
    } else {
        eprintln!("[scribe demo --verify] FAILED:");
        eprintln!("{}", result.combined);
        process::exit(1);
    }
}

/// --live tier: run the full LLM proof loop on a fresh scaffold.
fn run_demo_live(args: &DemoArgs, lake_dir: &str) {
    eprintln!("[scribe demo --live] building fresh scaffold from bundled assets...");

    let examples_dir = resolve_examples_dir();
    let gadget_path = format!("{examples_dir}/range-check/gadget.toml");
    let gadget = circuit_ir::load_toml_file(Path::new(&gadget_path)).unwrap_or_else(|e| {
        eprintln!("error: cannot load bundled demo asset {gadget_path}: {e}");
        process::exit(1);
    });
    let combined = lean_emit::emit_lean(&gadget).unwrap_or_else(|e| {
        eprintln!("error: cannot emit range-check scaffold: {e}");
        process::exit(1);
    });
    let out_path = format!("{lake_dir}/ZkGadgets/RangeCheckLive.lean");
    fs::write(&out_path, &combined).unwrap_or_else(|e| {
        eprintln!("error: cannot write live scaffold {out_path}: {e}");
        process::exit(1);
    });
    eprintln!("[scribe demo --live] wrote {out_path}");

    let system_prompt_path = resolve_system_prompt(args.system_prompt.as_deref());
    let system_prompt = system_prompt_path.map(|path| {
        fs::read_to_string(&path).unwrap_or_else(|e| {
            eprintln!("error: cannot read system prompt {path}: {e}");
            process::exit(1);
        })
    });

    let backend = make_backend(
        &args.backend,
        args.model.clone(),
        args.api_key.clone(),
        args.base_url.clone(),
    )
    .unwrap_or_else(|e| {
        eprintln!("error: {e}");
        process::exit(1);
    });
    eprintln!("[scribe demo --live] backend: {}", backend.name());

    let config = SessionConfig {
        lean_file: out_path.clone(),
        lake_dir: lake_dir.to_string(),
        max_iterations: 10,
        system_prompt,
        transcript: None,
        use_lsp: false,
        samples_per_iter: 1,
    };

    let (result, _journal) = session::run(&config, backend.as_ref());
    handle_session_result(result, &out_path);
}

// ── Tests ────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completed_evidence_survives_git_add_and_later_scratch_runs() {
        let dir = std::env::temp_dir().join(format!(
            "scribe-evidence-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let lake = dir.join("lean");
        let scratch = lake.join("ZkGadgets/Bench/Judge.lean");
        fs::create_dir_all(scratch.parent().unwrap()).unwrap();
        fs::write(dir.join(".gitignore"), include_str!("../../../.gitignore")).unwrap();
        let git = |args: &[&str]| {
            let result = process::Command::new("git")
                .args(args)
                .current_dir(&dir)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            result.stdout
        };
        git(&["init", "-q"]);
        for kind in [cache::CachedVerdict::Sound, cache::CachedVerdict::Unsound] {
            let original = format!("-- completed {kind:?} evidence\n");
            fs::write(&scratch, &original).unwrap();
            let evidence = persist_judge_evidence(
                lake.to_str().unwrap(),
                scratch.to_str().unwrap(),
                "abc123",
                kind,
            )
            .unwrap();
            fs::write(&scratch, "-- a subsequent attempt\n").unwrap();
            let later = persist_judge_evidence(
                lake.to_str().unwrap(),
                scratch.to_str().unwrap(),
                "abc123",
                kind,
            )
            .unwrap();
            assert_ne!(evidence, later);
            assert_eq!(fs::read_to_string(&evidence).unwrap(), original);
            git(&["add", "."]);
            let relative = Path::new(&evidence).strip_prefix(&dir).unwrap();
            let staged = git(&["show", &format!(":{}", relative.display())]);
            assert_eq!(staged, original.as_bytes());
        }
        let tracked = String::from_utf8(git(&["ls-files"])).unwrap();
        assert!(!tracked.contains("Bench/"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn failed_binding_probe_never_persists_unverified_judge_evidence() {
        let dir = std::env::temp_dir().join(format!(
            "scribe-fail-closed-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let lake = dir.join("lean");
        let scratch = lake.join("ZkGadgets/Bench/JudgeUnverified.lean");
        fs::create_dir_all(scratch.parent().unwrap()).unwrap();
        fs::write(&scratch, "theorem bogus : True := trivial\n").unwrap();

        let err = bind_and_persist_judge_evidence(
            lake.to_str().unwrap(),
            scratch.to_str().unwrap(),
            "deadbeef",
            cache::CachedVerdict::Sound,
            |_| Err("declaration missing or wrong type".into()),
        )
        .unwrap_err();
        assert!(err.contains("binding probe failed"));
        assert!(
            !lake.join("ZkGadgets/Evidence").exists(),
            "unverified artifact must never be written to ZkGadgets/Evidence"
        );

        let (persisted, audits) = bind_and_persist_judge_evidence(
            lake.to_str().unwrap(),
            scratch.to_str().unwrap(),
            "deadbeef",
            cache::CachedVerdict::Sound,
            |_| {
                Ok(cache::AuditReport {
                    axioms_ok: true,
                    uses_ok: Some(true),
                    artifact_audits: vec!["#audit_axioms".into()],
                })
            },
        )
        .unwrap();
        assert!(Path::new(&persisted).is_file());
        assert!(audits.axioms_ok);
        fs::remove_dir_all(dir).unwrap();
    }

    /// Confirm that the dry-run demo produces output with the gadget description
    /// and all four stage labels. No Lean / API key required — this runs in CI.
    #[test]
    fn demo_dryrun_output_contains_required_content() {
        // Capture stdout by running the dry-run logic and inspecting the expected
        // strings in the embedded constants (unit-level check; we cannot capture
        // println! output here without extra machinery, but we can verify the
        // constants are correct and that the stage labels array is complete).

        // The gadget description must mention range check semantics.
        assert!(
            DEMO_GADGET_DESCRIPTION.contains("range check"),
            "gadget description should mention range check"
        );
        assert!(
            DEMO_GADGET_DESCRIPTION.contains("{0,1}"),
            "gadget description should mention bit constraint"
        );

        // All 4 stage labels must be present and non-empty.
        assert_eq!(
            DEMO_STAGE_LABELS.len(),
            4,
            "should have exactly 4 stage labels"
        );
        for label in DEMO_STAGE_LABELS {
            assert!(!label.is_empty(), "stage label must not be empty");
        }
        assert!(
            DEMO_STAGE_LABELS[0].contains("IR"),
            "stage 1 should mention IR"
        );
        assert!(
            DEMO_STAGE_LABELS[1].contains("sorry"),
            "stage 2 should mention sorry"
        );
        assert!(
            DEMO_STAGE_LABELS[2].contains("loop"),
            "stage 3 should mention loop"
        );
        assert!(
            DEMO_STAGE_LABELS[3].contains("kernel"),
            "stage 4 should mention kernel"
        );

        // Snippet constants must contain representative tokens.
        assert!(DEMO_IR_SNIPPET.contains("range-check-8bit"));
        assert!(DEMO_SCAFFOLD_SNIPPET.contains("sorry"));
        assert!(DEMO_PROOF_LOOP_SNIPPET.contains("lake build"));
        assert!(DEMO_KERNEL_SNIPPET.contains("kernel"));
    }

    // These exercise the pure resolvers directly, so they never touch the
    // process environment and cannot race under the parallel test runner.

    #[test]
    fn resolve_dir_uses_explicit_first() {
        // Explicit flag wins even when an env value is present.
        assert_eq!(
            resolve_dir(Some("custom-lean"), Some("env-lean".to_string()), "lean"),
            "custom-lean"
        );
    }

    #[test]
    fn resolve_dir_falls_back_to_default() {
        assert_eq!(resolve_dir(None, None, "lean"), "lean");
    }

    #[test]
    fn resolve_dir_uses_env_when_no_flag() {
        assert_eq!(
            resolve_dir(None, Some("my-lean-dir".to_string()), "lean"),
            "my-lean-dir"
        );
    }

    #[test]
    fn resolve_system_prompt_uses_explicit_first() {
        assert_eq!(
            resolve_system_prompt_from(Some("/custom/prompt.md"), None).as_deref(),
            Some("/custom/prompt.md")
        );
    }

    #[test]
    fn resolve_system_prompt_falls_back_to_default() {
        assert_eq!(
            resolve_system_prompt_from(None, None).as_deref(),
            Some(FALLBACK_SYSTEM_PROMPT)
        );
    }
}
