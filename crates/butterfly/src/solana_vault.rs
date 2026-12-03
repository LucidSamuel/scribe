//! Typed finite-model search for a bounded Solana SPL / Anchor / Pinocchio vault.
//! Search is an untrusted witness producer; only an independently checked Lean
//! certificate can turn a candidate trace into a rejected invariant claim, and
//! only a separate universal Lean theorem can turn a safe control into Accept.

pub use crate::{CheckResult, Expected, SearchBudget, SearchStats};
use scribe_core::{
    Claim, Corpus, Diagnostics, Discrimination, Evidence, Instance, Oracle, Outcome, Reason,
    Verdict,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, VecDeque},
    fs,
    path::PathBuf,
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

pub const CAP: u32 = 8;

const RECEIPT: &str = "BUTTERFLY_SOLANA_VAULT_CHECKED_WITNESS_V1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct State {
    pub vault_reserve: u32,
    pub alice: u32,
    pub bob: u32,
    pub fee_vault: u32,
    pub unauthorized_drain: u32,
}

pub const INITIAL: State = State {
    vault_reserve: 8,
    alice: 0,
    bob: 0,
    fee_vault: 0,
    unauthorized_drain: 0,
};

impl State {
    pub fn total(self) -> u32 {
        self.vault_reserve + self.alice + self.bob + self.fee_vault
    }

    pub fn bounded(self) -> bool {
        [
            self.vault_reserve,
            self.alice,
            self.bob,
            self.fee_vault,
            self.unauthorized_drain,
        ]
        .iter()
        .all(|x| *x <= CAP)
    }

    pub fn invariant(self) -> bool {
        self.total() == CAP && self.unauthorized_drain == 0
    }

    pub fn balance(self, account: Account) -> u32 {
        match account {
            Account::Alice => self.alice,
            Account::Bob => self.bob,
        }
    }

    fn set_balance(&mut self, account: Account, value: u32) {
        match account {
            Account::Alice => self.alice = value,
            Account::Bob => self.bob = value,
        }
    }

    pub fn lean(self) -> String {
        format!(
            "{{ vault_reserve := {}, alice := {}, bob := {}, fee_vault := {}, unauthorized_drain := {} }}",
            self.vault_reserve, self.alice, self.bob, self.fee_vault, self.unauthorized_drain
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Account {
    Alice,
    Bob,
}

impl Account {
    pub fn lean(self) -> &'static str {
        match self {
            Self::Alice => ".alice",
            Self::Bob => ".bob",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    MintTo {
        signer: Account,
        recipient: Account,
        amount: u32,
    },
    Transfer {
        signer: Account,
        from: Account,
        to: Account,
        amount: u32,
    },
    SweepFee {
        signer: Account,
        recipient: Account,
        amount: u32,
    },
}

impl Action {
    pub fn lean(self) -> String {
        match self {
            Self::MintTo {
                signer,
                recipient,
                amount,
            } => format!(
                "(.mintTo {} {} {})",
                signer.lean(),
                recipient.lean(),
                amount
            ),
            Self::Transfer {
                signer,
                from,
                to,
                amount,
            } => format!(
                "(.transfer {} {} {} {})",
                signer.lean(),
                from.lean(),
                to.lean(),
                amount
            ),
            Self::SweepFee {
                signer,
                recipient,
                amount,
            } => format!(
                "(.sweepFee {} {} {})",
                signer.lean(),
                recipient.lean(),
                amount
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mutation {
    Baseline,
    SaturatingSubUnderflow,
    DuplicateAccountAlias,
    MissingAuthorityGuard,
    Token2022FeeMismatch,
    StrictMinBalance,
    UnreachableHookBonus,
}

impl Mutation {
    pub const ALL: [Self; 7] = [
        Self::Baseline,
        Self::SaturatingSubUnderflow,
        Self::DuplicateAccountAlias,
        Self::MissingAuthorityGuard,
        Self::Token2022FeeMismatch,
        Self::StrictMinBalance,
        Self::UnreachableHookBonus,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Baseline => "baseline",
            Self::SaturatingSubUnderflow => "saturating_sub_underflow",
            Self::DuplicateAccountAlias => "duplicate_account_alias",
            Self::MissingAuthorityGuard => "missing_authority_guard",
            Self::Token2022FeeMismatch => "token2022_fee_mismatch",
            Self::StrictMinBalance => "strict_min_balance",
            Self::UnreachableHookBonus => "unreachable_hook_bonus",
        }
    }

    pub fn lean(self) -> &'static str {
        match self {
            Self::Baseline => ".baseline",
            Self::SaturatingSubUnderflow => ".saturatingSubUnderflow",
            Self::DuplicateAccountAlias => ".duplicateAccountAlias",
            Self::MissingAuthorityGuard => ".missingAuthorityGuard",
            Self::Token2022FeeMismatch => ".token2022FeeMismatch",
            Self::StrictMinBalance => ".strictMinBalance",
            Self::UnreachableHookBonus => ".unreachableHookBonus",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Baseline => {
                "Original vault: mintTo authority=alice; transfer from!=to, amount < balance, debit amount + 1, credit amount, fee_vault + 1; sweepFee authority=alice"
            }
            Self::SaturatingSubUnderflow => {
                "Transfer guard relaxed: amount < balance -> amount <= balance; saturating_sub truncates debit while crediting recipient and fee_vault"
            }
            Self::DuplicateAccountAlias => {
                "Transfer drops from != to check under separate AccountInfo deserialization; self-transfer overwrites debit with pre-state balance + amount"
            }
            Self::MissingAuthorityGuard => {
                "SweepFee drops signer == alice authority check, allowing bob to drain fee_vault and increment unauthorized_drain"
            }
            Self::Token2022FeeMismatch => {
                "Transfer debits amount instead of amount + 1 while still crediting fee_vault + 1, inflating total supply"
            }
            Self::StrictMinBalance => {
                "Transfer guard tightened: amount < balance -> amount + 1 < balance (safe control)"
            }
            Self::UnreachableHookBonus => {
                "Transfer recipient credit doubles to 2 * amount only when amount > 8 (unreachable within cap)"
            }
        }
    }

    pub fn expected(self) -> Expected {
        match self {
            Self::Baseline | Self::StrictMinBalance => Expected::Safe,
            Self::UnreachableHookBonus => Expected::UnreachableFault,
            _ => Expected::Harmful,
        }
    }
}

/// Rust search semantics mirror `ZkGadgets.Butterfly.SolanaVault`; a match is not
/// itself proof of correctness.
pub fn step(variant: Mutation, s: State, action: Action) -> Option<State> {
    if !s.bounded() {
        return None;
    }
    let mut out = s;
    match action {
        Action::MintTo {
            signer,
            recipient,
            amount,
        } => {
            if signer != Account::Alice || !(1..=CAP).contains(&amount) || amount > s.vault_reserve
            {
                return None;
            }
            out.vault_reserve -= amount;
            out.set_balance(recipient, s.balance(recipient) + amount);
        }
        Action::Transfer {
            signer,
            from,
            to,
            amount,
        } => {
            if signer != from || !(1..=CAP).contains(&amount) {
                return None;
            }
            if variant != Mutation::DuplicateAccountAlias && from == to {
                return None;
            }
            let src_bal = s.balance(from);
            let guard = match variant {
                Mutation::SaturatingSubUnderflow => amount <= src_bal,
                Mutation::StrictMinBalance => amount + 1 < src_bal,
                _ => amount < src_bal,
            };
            if !guard {
                return None;
            }
            let dst_bal = s.balance(to);
            let debit = if variant == Mutation::Token2022FeeMismatch {
                amount
            } else {
                amount + 1
            };
            let credit = if variant == Mutation::UnreachableHookBonus && amount > CAP {
                2 * amount
            } else {
                amount
            };
            out.set_balance(from, src_bal.saturating_sub(debit));
            out.set_balance(to, dst_bal + credit);
            out.fee_vault += 1;
        }
        Action::SweepFee {
            signer,
            recipient,
            amount,
        } => {
            let authorized = variant == Mutation::MissingAuthorityGuard || signer == Account::Alice;
            if !authorized || !(1..=CAP).contains(&amount) || amount > s.fee_vault {
                return None;
            }
            out.fee_vault -= amount;
            if signer != Account::Alice {
                out.unauthorized_drain += amount;
            }
            out.set_balance(recipient, s.balance(recipient) + amount);
        }
    }
    out.bounded().then_some(out)
}

fn actions() -> Vec<Action> {
    let accounts = [Account::Alice, Account::Bob];
    let mut list = Vec::with_capacity(128);
    for amount in 1..=CAP {
        for signer in accounts {
            for recipient in accounts {
                list.push(Action::MintTo {
                    signer,
                    recipient,
                    amount,
                });
            }
        }
        for signer in accounts {
            for from in accounts {
                for to in accounts {
                    list.push(Action::Transfer {
                        signer,
                        from,
                        to,
                        amount,
                    });
                }
            }
        }
        for signer in accounts {
            for recipient in accounts {
                list.push(Action::SweepFee {
                    signer,
                    recipient,
                    amount,
                });
            }
        }
    }
    list
}

/// Budget large enough to exhaust the entire reachable safe state space (165 states).
pub fn exhaustive_budget() -> SearchBudget {
    SearchBudget {
        max_depth: 16,
        max_nodes: 20_000,
        max_edges: 500_000,
        max_duration: Duration::from_secs(10),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CandidateWitness {
    pub variant: Mutation,
    pub actions: Vec<Action>,
    pub states: Vec<State>,
    pub baseline_divergence: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct SearchResult {
    pub candidate: Option<CandidateWitness>,
    pub stats: SearchStats,
    pub termination: String,
}

/// FIFO search finds a shortest trace in this finite action alphabet when it
/// reaches an invariant violation. This algorithmic observation is NOT kernel-certified.
pub fn search(variant: Mutation, budget: SearchBudget) -> SearchResult {
    let start = Instant::now();
    let mut stats = SearchStats {
        nodes: 1,
        edges: 0,
        max_depth: 0,
        elapsed_ms: 0,
    };
    let mut queue = VecDeque::from([(INITIAL, 0usize)]);
    let mut parent = HashMap::<State, (State, Action)>::new();
    parent.insert(
        INITIAL,
        (
            INITIAL,
            Action::MintTo {
                signer: Account::Alice,
                recipient: Account::Alice,
                amount: 1,
            },
        ),
    );
    let alphabet = actions();
    let mut termination = "finite_frontier_exhausted";
    let mut found = None;
    let mut depth_limited = false;
    if budget.max_nodes == 0 {
        termination = "node_budget";
        queue.clear();
        stats.nodes = 0;
    }
    'bfs: while let Some((state, depth)) = queue.pop_front() {
        if depth >= budget.max_depth {
            depth_limited = true;
            continue;
        }
        for &action in &alphabet {
            if start.elapsed() >= budget.max_duration {
                termination = "time_budget";
                break 'bfs;
            }
            if stats.edges >= budget.max_edges {
                termination = "edge_budget";
                break 'bfs;
            }
            stats.edges += 1;
            let Some(next) = step(variant, state, action) else {
                continue;
            };
            if parent.contains_key(&next) {
                continue;
            }
            if stats.nodes >= budget.max_nodes {
                termination = "node_budget";
                break 'bfs;
            }
            parent.insert(next, (state, action));
            stats.nodes += 1;
            stats.max_depth = stats.max_depth.max(depth + 1);
            if !next.invariant() {
                let mut states = vec![next];
                let mut acts = vec![];
                let mut cursor = next;
                while cursor != INITIAL {
                    let (previous, a) = parent[&cursor];
                    acts.push(a);
                    states.push(previous);
                    cursor = previous;
                }
                acts.reverse();
                states.reverse();
                let divergence = acts
                    .iter()
                    .enumerate()
                    .find(|(i, a)| {
                        step(Mutation::Baseline, states[*i], **a) != Some(states[*i + 1])
                    })
                    .map(|(i, _)| i)
                    .expect("baseline preserves the vault invariant");
                found = Some(CandidateWitness {
                    variant,
                    actions: acts,
                    states,
                    baseline_divergence: divergence,
                });
                termination = "candidate_found";
                break 'bfs;
            }
            queue.push_back((next, depth + 1));
        }
    }
    if found.is_none() && termination == "finite_frontier_exhausted" && depth_limited {
        termination = "depth_budget";
    }
    stats.elapsed_ms = start.elapsed().as_millis();
    SearchResult {
        candidate: found,
        stats,
        termination: termination.into(),
    }
}

pub trait SolanaWitnessChecker {
    fn check(&self, candidate: &CandidateWitness) -> CheckResult;
    fn check_safety(&self, _variant: Mutation) -> CheckResult {
        CheckResult::Unavailable("No independent safety proof checker configured".into())
    }
}

/// Only typed finite values enter generated Lean. This is a trusted-source
/// checker, NOT a sandbox for model-generated Lean or an untrusted Lake project.
pub struct SolanaLeanChecker {
    lake_dir: PathBuf,
    output_dir: PathBuf,
    timeout: Duration,
}

impl SolanaLeanChecker {
    pub fn new(lake_dir: PathBuf, output_dir: PathBuf, timeout: Duration) -> Self {
        Self {
            lake_dir,
            output_dir,
            timeout,
        }
    }
}

fn validate_candidate(c: &CandidateWitness) -> Result<(), String> {
    if c.actions.is_empty()
        || c.actions.len() > 1000
        || c.states.len() != c.actions.len() + 1
        || c.states.first() != Some(&INITIAL)
    {
        return Err("invalid trace shape or initial state".into());
    }
    if c.states.iter().any(|s| !s.bounded()) {
        return Err("state outside finite domain".into());
    }
    for (i, a) in c.actions.iter().enumerate() {
        if step(c.variant, c.states[i], *a) != Some(c.states[i + 1]) {
            return Err(format!("invalid transition {i}"));
        }
    }
    let first = c
        .actions
        .iter()
        .enumerate()
        .find(|(i, a)| step(Mutation::Baseline, c.states[*i], **a) != Some(c.states[*i + 1]))
        .map(|(i, _)| i);
    if first != Some(c.baseline_divergence) {
        return Err("incorrect first baseline divergence".into());
    }
    if c.states.last().unwrap().invariant() {
        return Err("trace does not violate vault invariant".into());
    }
    Ok(())
}

/// Frozen source checks every intermediate state, first baseline divergence,
/// and `¬ invariant finalState`, audited via `#audit_axioms`.
pub fn certificate_source(c: &CandidateWitness) -> Result<String, String> {
    validate_candidate(c)?;
    let mut propositions = vec![format!("({} : State) = initial", c.states[0].lean())];
    for (i, a) in c.actions.iter().enumerate() {
        propositions.push(format!(
            "step {} {} {} = some {}",
            c.variant.lean(),
            c.states[i].lean(),
            a.lean(),
            c.states[i + 1].lean()
        ));
        if i <= c.baseline_divergence {
            propositions.push(format!(
                "step .baseline {} {} {} some {}",
                c.states[i].lean(),
                a.lean(),
                if i == c.baseline_divergence {
                    "≠"
                } else {
                    "="
                },
                c.states[i + 1].lean()
            ));
        }
    }
    propositions.push(format!("¬ invariant {}", c.states.last().unwrap().lean()));
    Ok(format!(
        "import ZkGadgets.Butterfly.SolanaVault\nimport ZkGadgets.Audit\nopen Butterfly.SolanaVault\nset_option maxRecDepth 10000\nset_option maxHeartbeats 2000000\ntheorem solanaVaultWitness :\n  {} := by decide\n#audit_axioms solanaVaultWitness\n#eval IO.println \"{RECEIPT}\"\n",
        propositions.join(" ∧\n  ")
    ))
}

/// Standalone Lean theorem source checking universal invariant preservation for
/// the three safe controls (`baseline`, `strict_min_balance`, `unreachable_hook_bonus`).
pub fn safe_theorem_source(variant: Mutation) -> Result<String, String> {
    let theorem = match variant {
        Mutation::Baseline => "baseline_safe",
        Mutation::StrictMinBalance => "strictMinBalance_safe",
        Mutation::UnreachableHookBonus => "unreachableHookBonus_safe",
        _ => {
            return Err("No independent safety theorem for this variant".into());
        }
    };
    Ok(format!(
        "import ZkGadgets.Butterfly.SolanaVault\nimport ZkGadgets.Audit\nopen Butterfly.SolanaVault\ntheorem solanaVaultSafety (actions : List Action) (t : State) : execute {} actions = some t → invariant t := {}\n#audit_axioms solanaVaultSafety\n#eval IO.println \"{RECEIPT}\"\n",
        variant.lean(),
        theorem
    ))
}

static NEXT: AtomicU64 = AtomicU64::new(0);

fn run_bounded(
    mut command: Command,
    dir: &std::path::Path,
    label: &str,
    deadline: Instant,
) -> Result<String, String> {
    let out_path = dir.join(format!("{label}-stdout.log"));
    let err_path = dir.join(format!("{label}-stderr.log"));
    command
        .stdin(Stdio::null())
        .stdout(fs::File::create(&out_path).map_err(|e| e.to_string())?)
        .stderr(fs::File::create(&err_path).map_err(|e| e.to_string())?);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    if Instant::now() >= deadline {
        return Err("Lean deadline exhausted before launch".into());
    }
    let mut child = command
        .spawn()
        .map_err(|e| format!("cannot start Lean: {e}"))?;
    let terminate = |child: &mut std::process::Child| {
        #[cfg(unix)]
        {
            let _ = Command::new("kill")
                .args(["-KILL", "--", &format!("-{}", child.id())])
                .status();
        }
        let _ = child.kill();
        let _ = child.wait();
    };
    let status = loop {
        let output_size = fs::metadata(&out_path).map(|m| m.len()).unwrap_or(0)
            + fs::metadata(&err_path).map(|m| m.len()).unwrap_or(0);
        if Instant::now() >= deadline || output_size > 4 * 1024 * 1024 {
            terminate(&mut child);
            return Err(format!(
                "Lean timeout or output budget exhausted; evidence {}",
                dir.display()
            ));
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(e) => {
                terminate(&mut child);
                return Err(e.to_string());
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let final_output_size = fs::metadata(&out_path).map(|m| m.len()).unwrap_or(0)
        + fs::metadata(&err_path).map(|m| m.len()).unwrap_or(0);
    if Instant::now() >= deadline || final_output_size > 4 * 1024 * 1024 {
        return Err("Lean completed outside time/output budget".into());
    }
    if !status.success() {
        return Err(format!(
            "Lean {label} failed ({status}); evidence {}",
            dir.display()
        ));
    }
    let stdout = fs::read_to_string(&out_path).map_err(|e| e.to_string())?;
    Ok(stdout)
}

impl SolanaLeanChecker {
    fn verify_source(&self, variant: Mutation, source: String, summary: &str) -> CheckResult {
        let run = || -> Result<Evidence, String> {
            use sha2::{Digest, Sha256};
            let start = Instant::now();
            let deadline = start.checked_add(self.timeout).ok_or("invalid timeout")?;
            fs::create_dir_all(&self.output_dir).map_err(|e| e.to_string())?;
            let dir = loop {
                let dir = self.output_dir.join(format!(
                    "solana-vault-{}-{}-{}",
                    variant.as_str(),
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ));
                match fs::create_dir(&dir) {
                    Ok(()) => break fs::canonicalize(dir).map_err(|e| e.to_string())?,
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err(e.to_string()),
                }
            };
            let source_path = dir.join("Witness.lean");
            fs::write(&source_path, &source).map_err(|e| e.to_string())?;
            let mut hashes = std::collections::BTreeMap::new();
            for (relative, snapshot) in [
                ("ZkGadgets/Butterfly/SolanaVault.lean", "SolanaVault.lean"),
                ("ZkGadgets/Audit.lean", "Audit.lean"),
                ("lean-toolchain", "lean-toolchain"),
                ("lakefile.toml", "lakefile.toml"),
                ("lake-manifest.json", "lake-manifest.json"),
            ] {
                let bytes = fs::read(self.lake_dir.join(relative)).map_err(|e| e.to_string())?;
                hashes.insert(
                    relative.to_string(),
                    format!("{:x}", Sha256::digest(&bytes)),
                );
                fs::write(dir.join(snapshot), bytes).map_err(|e| e.to_string())?;
            }
            hashes.insert(
                "Witness.lean".into(),
                format!("{:x}", Sha256::digest(source.as_bytes())),
            );
            fs::write(
                dir.join("sha256.json"),
                serde_json::to_vec_pretty(&hashes).unwrap(),
            )
            .map_err(|e| e.to_string())?;
            let mut build = Command::new("lake");
            build
                .args([
                    "build",
                    "ZkGadgets.Butterfly.SolanaVault",
                    "ZkGadgets.Audit",
                ])
                .current_dir(&self.lake_dir);
            run_bounded(build, &dir, "build", deadline)?;
            let mut check = Command::new("lake");
            check
                .args(["env", "lean"])
                .arg(&source_path)
                .current_dir(&self.lake_dir);
            let stdout = run_bounded(check, &dir, "check", deadline)?;
            if !stdout.lines().any(|l| l == RECEIPT) {
                return Err(format!(
                    "Lean acceptance receipt missing; evidence {}",
                    dir.display()
                ));
            }
            // Do not bind evidence to a different source revision during a concurrent edit.
            for (relative, hash) in &hashes {
                if relative != "Witness.lean" {
                    let bytes =
                        fs::read(self.lake_dir.join(relative)).map_err(|e| e.to_string())?;
                    if format!("{:x}", Sha256::digest(bytes)) != *hash {
                        return Err("Trusted Lean sources changed during checking".into());
                    }
                }
            }
            if Instant::now() >= deadline {
                return Err("Lean completed after deadline".into());
            }
            Ok(Evidence {
                summary: summary.into(),
                details: vec![
                    format!("certificate: {}", source_path.display()),
                    format!("evidence directory: {}", dir.display()),
                    format!("verifier elapsed ms: {}", start.elapsed().as_millis()),
                    format!("source SHA-256 manifest: {}", dir.join("sha256.json").display()),
                    "Trusted local Lean/Lake project and fixed emitter; no native_decide or custom axioms".into(),
                    "Shortest-trace search observation is not part of the checked theorem".into(),
                ],
            })
        };
        match run() {
            Ok(e) => CheckResult::Verified(e),
            Err(e) => CheckResult::Unavailable(e),
        }
    }
}

impl SolanaWitnessChecker for SolanaLeanChecker {
    fn check(&self, c: &CandidateWitness) -> CheckResult {
        let source = match certificate_source(c) {
            Ok(s) => s,
            Err(e) => return CheckResult::Invalid(e),
        };
        self.verify_source(
            c.variant,
            source,
            "Lean checked every mutant transition, vault invariant violation, and first baseline divergence",
        )
    }

    fn check_safety(&self, variant: Mutation) -> CheckResult {
        let source = match safe_theorem_source(variant) {
            Ok(s) => s,
            Err(e) => return CheckResult::Unavailable(e),
        };
        self.verify_source(
            variant,
            source,
            "Lean checked universal vault invariant preservation using a separate safety theorem, not search absence",
        )
    }
}

#[derive(Clone, Copy)]
pub struct SolanaVaultClaim;

impl Claim for SolanaVaultClaim {
    type Subject = Mutation;

    fn kind(&self) -> &'static str {
        "solana-vault-invariant"
    }

    fn describe(&self) -> String {
        "Every reachable Solana vault state conserves total supply (8) and has zero unauthorized fee drain".into()
    }
}

pub struct SolanaVaultCorpus;

impl Corpus<SolanaVaultClaim> for SolanaVaultCorpus {
    fn negatives(&self) -> Vec<Instance<SolanaVaultClaim>> {
        instances(true)
    }

    fn positives(&self) -> Vec<Instance<SolanaVaultClaim>> {
        instances(false)
    }

    fn version(&self) -> &str {
        "butterfly-solana-vault-v1"
    }
}

fn instances(harmful: bool) -> Vec<Instance<SolanaVaultClaim>> {
    Mutation::ALL
        .into_iter()
        .filter(|v| (v.expected() == Expected::Harmful) == harmful)
        .map(|v| Instance {
            id: v.as_str().into(),
            claim: SolanaVaultClaim,
            subject: v,
        })
        .collect()
}

fn adjudicate_result(
    checker: &impl SolanaWitnessChecker,
    variant: Mutation,
    result: &SearchResult,
) -> (Outcome, &'static str) {
    // The fixed theorem registry is independent of corpus labels. No theorem
    // for a variant means ordinary bounded inconclusiveness, not tool failure.
    if result.candidate.is_none()
        && !matches!(
            variant,
            Mutation::Baseline | Mutation::StrictMinBalance | Mutation::UnreachableHookBonus
        )
    {
        return (
            Outcome::Undetermined(Reason {
                summary: format!(
                    "No exploit found: {}; no independent safety theorem configured",
                    result.termination
                ),
            }),
            "not_attempted",
        );
    }
    let checked = match &result.candidate {
        Some(c) => checker.check(c),
        None => checker.check_safety(variant),
    };
    match checked {
        CheckResult::Verified(e) if result.candidate.is_some() => (
            Outcome::Reject(Diagnostics {
                summary: e.summary,
                details: e.details,
            }),
            "checked_refutation",
        ),
        CheckResult::Verified(e) => (Outcome::Accept(e), "checked_safe"),
        CheckResult::Invalid(e) => (Outcome::Undetermined(Reason { summary: e }), "rejected"),
        CheckResult::Unavailable(e) => (
            Outcome::Undetermined(Reason {
                summary: format!(
                    "{e}; search termination: {}. Search absence does not prove safety.",
                    result.termination
                ),
            }),
            "unavailable",
        ),
    }
}

pub struct SolanaVaultOracle<C> {
    pub checker: C,
    pub budget: SearchBudget,
}

impl<C: SolanaWitnessChecker> Oracle<SolanaVaultClaim> for SolanaVaultOracle<C> {
    fn adjudicate(&self, _: &SolanaVaultClaim, subject: &Mutation) -> Outcome {
        adjudicate_result(&self.checker, *subject, &search(*subject, self.budget)).0
    }
}

#[derive(Serialize)]
pub struct SolanaCaseReport {
    pub variant: Mutation,
    pub expected: Expected,
    pub original_rule: &'static str,
    pub mutant_rule: &'static str,
    pub search: SearchResult,
    pub verification_status: &'static str,
    pub verifier_elapsed_ms: u128,
    pub verdict: Verdict,
}

#[derive(Serialize)]
pub struct SolanaEvaluationReport {
    pub schema_version: u32,
    pub corpus_version: &'static str,
    pub budget: SearchBudget,
    pub cases: Vec<SolanaCaseReport>,
    pub checked_witnesses: usize,
    pub harmful_total: usize,
    pub safe_false_accusations: usize,
    pub safe_total: usize,
    pub limitations: Vec<&'static str>,
}

/// Corpus labels measure results after checking; they never decide an outcome.
pub fn evaluate(
    checker: &impl SolanaWitnessChecker,
    budget: SearchBudget,
) -> SolanaEvaluationReport {
    let raw: Vec<_> = Mutation::ALL
        .into_iter()
        .map(|variant| {
            let search = search(variant, budget);
            let start = Instant::now();
            let (outcome, status) = adjudicate_result(checker, variant, &search);
            (
                variant,
                search,
                outcome,
                status,
                start.elapsed().as_millis(),
            )
        })
        .collect();
    struct Cached<'a>(&'a [(Mutation, SearchResult, Outcome, &'static str, u128)]);
    impl Oracle<SolanaVaultClaim> for Cached<'_> {
        fn adjudicate(&self, _: &SolanaVaultClaim, s: &Mutation) -> Outcome {
            self.0
                .iter()
                .find(|(v, _, _, _, _)| v == s)
                .unwrap()
                .2
                .clone()
        }
    }
    let measurement = scribe_core::validate(&Cached(&raw), &SolanaVaultCorpus);
    let checked_witnesses = raw
        .iter()
        .filter(|(_, _, o, _, _)| matches!(o, Outcome::Reject(_)))
        .count();
    let safe_false_accusations = raw
        .iter()
        .filter(|(v, _, o, _, _)| {
            v.expected() != Expected::Harmful && matches!(o, Outcome::Reject(_))
        })
        .count();
    let cases = raw
        .into_iter()
        .map(
            |(variant, search, outcome, verification_status, verifier_elapsed_ms)| {
                SolanaCaseReport {
                    variant,
                    expected: variant.expected(),
                    original_rule: Mutation::Baseline.description(),
                    mutant_rule: variant.description(),
                    search,
                    verification_status,
                    verifier_elapsed_ms,
                    verdict: Verdict::new(outcome, Discrimination::Measured(measurement.clone())),
                }
            },
        )
        .collect();
    SolanaEvaluationReport {
        schema_version: 1,
        corpus_version: "butterfly-solana-vault-v1",
        budget,
        cases,
        checked_witnesses,
        harmful_total: 4,
        safe_false_accusations,
        safe_total: 3,
        limitations: vec![
            "Bounded finite Solana vault model: balances and fees capped at 8, actions restricted to mintTo/transfer/sweepFee amounts 1..8; not evidence about deployed programs",
            "Search absence never proves safety; Accept requires a separate independently checked universal safety theorem",
            "BFS shortest witness is relative to this initial state and action alphabet and is not kernel-certified",
            "Only trusted fixed Lean templates run; local Lean toolchain, imports, emitter, and audit are in the trust boundary",
        ],
    }
}

/// Convenience entry point running the full Solana vault evaluation through `SolanaLeanChecker`.
pub fn evaluate_with_lean(
    lake_dir: PathBuf,
    output_dir: PathBuf,
    timeout: Duration,
    budget: SearchBudget,
) -> SolanaEvaluationReport {
    let checker = SolanaLeanChecker::new(lake_dir, output_dir, timeout);
    evaluate(&checker, budget)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn harmful_variants_have_valid_traces_and_safe_controls_do_not() {
        let budget = exhaustive_budget();
        for variant in Mutation::ALL {
            let result = search(variant, budget);
            if variant.expected() == Expected::Harmful {
                let c = result
                    .candidate
                    .expect("planted Solana vault mutation must be reachable");
                validate_candidate(&c).unwrap();
                assert!(!c.states.last().unwrap().invariant());
                let cert = certificate_source(&c).unwrap();
                assert!(cert.contains("import ZkGadgets.Butterfly.SolanaVault"));
                assert!(cert.contains("#audit_axioms solanaVaultWitness"));
                assert!(cert.contains("¬ invariant"));
                assert!(!cert.contains("native_decide"));
            } else {
                assert!(result.candidate.is_none(), "{variant:?}");
                assert_eq!(result.termination, "finite_frontier_exhausted");
                let safe_src = safe_theorem_source(variant).unwrap();
                assert!(safe_src.contains("#audit_axioms solanaVaultSafety"));
                assert!(safe_src.contains(variant.lean()));
            }
        }
    }

    #[test]
    fn duplicate_account_alias_catches_self_transfer_exploit() {
        let c = search(Mutation::DuplicateAccountAlias, SearchBudget::default())
            .candidate
            .expect("duplicate_account_alias must be reachable");
        validate_candidate(&c).unwrap();
        assert!(
            c.actions
                .iter()
                .any(|a| matches!(a, Action::Transfer { from, to, .. } if from == to)),
            "expected a self-transfer (from == to) exploit, got {:?}",
            c.actions
        );
        assert!(c.states.last().unwrap().total() > CAP);
        assert_eq!(c.states.last().unwrap().unauthorized_drain, 0);
        let source = certificate_source(&c).unwrap();
        assert!(source.contains("step .duplicateAccountAlias"));
        assert!(source.contains("≠ some"));
    }

    #[test]
    fn missing_authority_guard_catches_bob_fee_sweep() {
        let c = search(Mutation::MissingAuthorityGuard, SearchBudget::default())
            .candidate
            .expect("missing_authority_guard must be reachable");
        validate_candidate(&c).unwrap();
        assert!(
            c.actions
                .iter()
                .any(|a| matches!(a, Action::SweepFee { signer, .. } if *signer == Account::Bob)),
            "expected a non-authority (bob) fee sweep, got {:?}",
            c.actions
        );
        let last = c.states.last().unwrap();
        assert_eq!(last.total(), CAP);
        assert!(last.unauthorized_drain > 0);
        assert!(!last.invariant());
    }

    #[test]
    fn saturating_sub_underflow_and_token2022_fee_mismatch_break_supply() {
        let underflow = search(Mutation::SaturatingSubUnderflow, SearchBudget::default())
            .candidate
            .unwrap();
        validate_candidate(&underflow).unwrap();
        assert_eq!(underflow.actions.len(), 2);
        assert_eq!(underflow.baseline_divergence, 1);
        assert_eq!(underflow.states.last().unwrap().total(), 9);

        let mismatch = search(Mutation::Token2022FeeMismatch, SearchBudget::default())
            .candidate
            .unwrap();
        validate_candidate(&mismatch).unwrap();
        assert_eq!(mismatch.actions.len(), 2);
        assert_eq!(mismatch.baseline_divergence, 1);
        assert_eq!(mismatch.states.last().unwrap().total(), 9);
    }

    #[test]
    fn witness_tampering_is_rejected_before_emission() {
        let c = search(Mutation::SaturatingSubUnderflow, SearchBudget::default())
            .candidate
            .unwrap();

        let mut bad = c.clone();
        bad.states[1].alice = 3;
        assert!(certificate_source(&bad).is_err());

        let mut bad = c.clone();
        bad.variant = Mutation::Baseline;
        assert!(certificate_source(&bad).is_err());

        let mut bad = c.clone();
        bad.baseline_divergence = 0;
        assert!(certificate_source(&bad).is_err());

        let mut bad = c.clone();
        bad.actions[1] = Action::Transfer {
            signer: Account::Bob,
            from: Account::Bob,
            to: Account::Alice,
            amount: 1,
        };
        assert!(certificate_source(&bad).is_err());

        let mut bad = c;
        bad.states[0].vault_reserve = 9;
        assert!(certificate_source(&bad).is_err());
    }

    #[test]
    fn safe_theorem_source_rejects_harmful_variants() {
        for variant in Mutation::ALL {
            let res = safe_theorem_source(variant);
            if variant.expected() == Expected::Harmful {
                assert!(res.is_err(), "{variant:?} must not have a safety theorem");
            } else {
                assert!(res.is_ok(), "{variant:?} must have a safety theorem");
            }
        }
    }

    struct Unavailable;
    impl SolanaWitnessChecker for Unavailable {
        fn check(&self, _: &CandidateWitness) -> CheckResult {
            CheckResult::Unavailable("test unavailable".into())
        }
    }

    #[test]
    fn candidate_is_not_a_checked_refutation() {
        let report = evaluate(&Unavailable, SearchBudget::default());
        assert_eq!(report.checked_witnesses, 0);
        assert_eq!(report.safe_false_accusations, 0);
        assert_eq!(report.harmful_total, 4);
        assert_eq!(report.safe_total, 3);
        assert!(report
            .cases
            .iter()
            .all(|c| matches!(c.verdict.outcome(), Outcome::Undetermined(_))));
    }

    #[test]
    fn budgets_are_reported_and_never_prove_safety() {
        for (budget, expected) in [
            (
                SearchBudget {
                    max_nodes: 0,
                    ..Default::default()
                },
                "node_budget",
            ),
            (
                SearchBudget {
                    max_edges: 0,
                    ..Default::default()
                },
                "edge_budget",
            ),
            (
                SearchBudget {
                    max_depth: 0,
                    ..Default::default()
                },
                "depth_budget",
            ),
            (
                SearchBudget {
                    max_duration: Duration::ZERO,
                    ..Default::default()
                },
                "time_budget",
            ),
        ] {
            let result = search(Mutation::SaturatingSubUnderflow, budget);
            assert_eq!(result.termination, expected);
            assert!(result.candidate.is_none());
        }
    }
}
