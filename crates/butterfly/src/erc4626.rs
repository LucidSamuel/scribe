//! Typed finite-model search for a bounded ERC-4626 tokenized vault.
//!
//! Search is an untrusted witness producer; only an independent checker
//! (such as [`LeanChecker`] against `ZkGadgets.Butterfly.Erc4626Vault`) can turn
//! a witness into a rejected vault-invariant claim or certify a safe control.

use crate::{CheckResult, Expected, SearchBudget, SearchStats};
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct State {
    pub external_assets: u32,
    pub vault_assets: u32,
    pub total_shares: u32,
    pub alice_assets: u32,
    pub alice_shares: u32,
    pub bob_assets: u32,
    pub bob_shares: u32,
}

pub const INITIAL: State = State {
    external_assets: 8,
    vault_assets: 0,
    total_shares: 0,
    alice_assets: 0,
    alice_shares: 0,
    bob_assets: 0,
    bob_shares: 0,
};

impl State {
    pub fn total_assets(self) -> u32 {
        self.external_assets + self.vault_assets + self.alice_assets + self.bob_assets
    }

    pub fn bounded(self) -> bool {
        [
            self.external_assets,
            self.vault_assets,
            self.total_shares,
            self.alice_assets,
            self.alice_shares,
            self.bob_assets,
            self.bob_shares,
        ]
        .iter()
        .all(|x| *x <= CAP)
    }

    /// Vault safety invariant: asset conservation (`total_assets == 8`), exact share
    /// accounting (`alice_shares + bob_shares == total_shares`), and 1:1+ vault solvency
    /// (`total_shares <= vault_assets`).
    pub fn invariant(self) -> bool {
        self.total_assets() == INITIAL.total_assets()
            && self.alice_shares + self.bob_shares == self.total_shares
            && self.total_shares <= self.vault_assets
    }

    fn user_assets(self, user: Account) -> u32 {
        match user {
            Account::Alice => self.alice_assets,
            Account::Bob => self.bob_assets,
        }
    }

    fn set_user_assets(&mut self, user: Account, amount: u32) {
        match user {
            Account::Alice => self.alice_assets = amount,
            Account::Bob => self.bob_assets = amount,
        }
    }

    fn user_shares(self, user: Account) -> u32 {
        match user {
            Account::Alice => self.alice_shares,
            Account::Bob => self.bob_shares,
        }
    }

    fn set_user_shares(&mut self, user: Account, shares: u32) {
        match user {
            Account::Alice => self.alice_shares = shares,
            Account::Bob => self.bob_shares = shares,
        }
    }

    fn lean(self) -> String {
        format!(
            "{{ external_assets := {}, vault_assets := {}, total_shares := {}, alice_assets := {}, alice_shares := {}, bob_assets := {}, bob_shares := {} }}",
            self.external_assets,
            self.vault_assets,
            self.total_shares,
            self.alice_assets,
            self.alice_shares,
            self.bob_assets,
            self.bob_shares,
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
    fn lean(self) -> &'static str {
        match self {
            Self::Alice => ".alice",
            Self::Bob => ".bob",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    Fund { user: Account, amount: u32 },
    Deposit { user: Account, assets: u32 },
    Redeem { user: Account, shares: u32 },
    Donate { user: Account, assets: u32 },
}

impl Action {
    fn lean(self) -> String {
        match self {
            Self::Fund { user, amount } => format!("(.fund {} {})", user.lean(), amount),
            Self::Deposit { user, assets } => format!("(.deposit {} {})", user.lean(), assets),
            Self::Redeem { user, shares } => format!("(.redeem {} {})", user.lean(), shares),
            Self::Donate { user, assets } => format!("(.donate {} {})", user.lean(), assets),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mutation {
    Baseline,
    RoundingUpRedeem,
    RoundingUpDeposit,
    SolvencyGuardRelax,
    ReentrancyDoubleRedeem,
    StrictDepositFloor,
    UnreachableFlashBonus,
}

impl Mutation {
    pub const ALL: [Self; 7] = [
        Self::Baseline,
        Self::RoundingUpRedeem,
        Self::RoundingUpDeposit,
        Self::SolvencyGuardRelax,
        Self::ReentrancyDoubleRedeem,
        Self::StrictDepositFloor,
        Self::UnreachableFlashBonus,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Baseline => "baseline",
            Self::RoundingUpRedeem => "rounding_up_redeem",
            Self::RoundingUpDeposit => "rounding_up_deposit",
            Self::SolvencyGuardRelax => "solvency_guard_relax",
            Self::ReentrancyDoubleRedeem => "reentrancy_double_redeem",
            Self::StrictDepositFloor => "strict_deposit_floor",
            Self::UnreachableFlashBonus => "unreachable_flash_bonus",
        }
    }

    fn lean(self) -> &'static str {
        match self {
            Self::Baseline => ".baseline",
            Self::RoundingUpRedeem => ".roundingUpRedeem",
            Self::RoundingUpDeposit => ".roundingUpDeposit",
            Self::SolvencyGuardRelax => ".solvencyGuardRelax",
            Self::ReentrancyDoubleRedeem => ".reentrancyDoubleRedeem",
            Self::StrictDepositFloor => ".strictDepositFloor",
            Self::UnreachableFlashBonus => ".unreachableFlashBonus",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Baseline => {
                "ERC-4626 baseline: floor-rounding deposit/redeem, ownership guards, direct donations"
            }
            Self::RoundingUpRedeem => {
                "Redeem payout rounds up (+ total_shares before div), breaking 1:1+ share solvency"
            }
            Self::RoundingUpDeposit => {
                "Deposit share minting rounds up (+ vault_assets before div), minting unbacked shares"
            }
            Self::SolvencyGuardRelax => {
                "Redeem drops shares <= user_shares guard, letting a non-holder burn total_shares"
            }
            Self::ReentrancyDoubleRedeem => {
                "Redeem pays out 2 * assetsOut (CEI reentrancy), breaking asset conservation and solvency"
            }
            Self::StrictDepositFloor => {
                "Deposit enforces assets >= 2 floor (strict safe control)"
            }
            Self::UnreachableFlashBonus => {
                "Deposit mints 2 * assets bonus shares only when assets > 8 (unreachable branch)"
            }
        }
    }

    pub fn expected(self) -> Expected {
        match self {
            Self::Baseline | Self::StrictDepositFloor => Expected::Safe,
            Self::UnreachableFlashBonus => Expected::UnreachableFault,
            _ => Expected::Harmful,
        }
    }
}

/// Rust search semantics mirror `ZkGadgets.Butterfly.Erc4626Vault`; a match is not
/// itself a proof of correctness.
pub fn step(variant: Mutation, s: State, action: Action) -> Option<State> {
    if !s.bounded() {
        return None;
    }
    let mut out = s;
    match action {
        Action::Fund { user, amount } => {
            if !(1..=CAP).contains(&amount) || amount > s.external_assets {
                return None;
            }
            out.external_assets -= amount;
            out.set_user_assets(user, s.user_assets(user) + amount);
        }
        Action::Deposit { user, assets } => {
            let allowed = match variant {
                Mutation::StrictDepositFloor => (2..=CAP).contains(&assets),
                _ => (1..=CAP).contains(&assets),
            };
            if !allowed || assets > s.user_assets(user) {
                return None;
            }
            let shares = if variant == Mutation::UnreachableFlashBonus && assets > CAP {
                2 * assets
            } else if s.total_shares == 0 {
                assets
            } else {
                let numer = if variant == Mutation::RoundingUpDeposit {
                    assets * s.total_shares + s.vault_assets
                } else {
                    assets * s.total_shares
                };
                numer.checked_div(s.vault_assets)?
            };
            if shares == 0 {
                return None;
            }
            out.set_user_assets(user, s.user_assets(user) - assets);
            out.vault_assets += assets;
            out.set_user_shares(user, s.user_shares(user) + shares);
            out.total_shares += shares;
        }
        Action::Redeem { user, shares } => {
            if !(1..=CAP).contains(&shares) || s.total_shares == 0 {
                return None;
            }
            let guard = match variant {
                Mutation::SolvencyGuardRelax => true,
                _ => shares <= s.user_shares(user),
            };
            if !guard {
                return None;
            }
            let assets_out = match variant {
                Mutation::RoundingUpRedeem => {
                    (shares * s.vault_assets + s.total_shares) / s.total_shares
                }
                _ => (shares * s.vault_assets) / s.total_shares,
            };
            if assets_out > s.vault_assets {
                return None;
            }
            let payout = if variant == Mutation::ReentrancyDoubleRedeem {
                2 * assets_out
            } else {
                assets_out
            };
            out.set_user_shares(user, s.user_shares(user).saturating_sub(shares));
            out.total_shares = s.total_shares.saturating_sub(shares);
            out.vault_assets = s.vault_assets.saturating_sub(payout);
            out.set_user_assets(user, s.user_assets(user) + payout);
        }
        Action::Donate { user, assets } => {
            if !(1..=CAP).contains(&assets) || assets > s.user_assets(user) {
                return None;
            }
            out.set_user_assets(user, s.user_assets(user) - assets);
            out.vault_assets += assets;
        }
    }
    out.bounded().then_some(out)
}

fn actions() -> impl Iterator<Item = Action> {
    [Account::Alice, Account::Bob].into_iter().flat_map(|user| {
        (1..=CAP).flat_map(move |amount| {
            [
                Action::Fund { user, amount },
                Action::Deposit {
                    user,
                    assets: amount,
                },
                Action::Redeem {
                    user,
                    shares: amount,
                },
                Action::Donate {
                    user,
                    assets: amount,
                },
            ]
        })
    })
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
            Action::Fund {
                user: Account::Alice,
                amount: 1,
            },
        ),
    );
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
        for action in actions() {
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

pub trait WitnessChecker {
    fn check(&self, candidate: &CandidateWitness) -> CheckResult;
    fn check_safety(&self, _variant: Mutation) -> CheckResult {
        CheckResult::Unavailable("No independent safety proof checker configured".into())
    }
}

/// Trusted-source Lean checker for `ZkGadgets.Butterfly.Erc4626Vault`.
/// Only typed finite values enter generated Lean.
pub struct LeanChecker {
    lake_dir: PathBuf,
    output_dir: PathBuf,
    timeout: Duration,
}

impl LeanChecker {
    pub fn new(lake_dir: PathBuf, output_dir: PathBuf, timeout: Duration) -> Self {
        Self {
            lake_dir,
            output_dir,
            timeout,
        }
    }
}

pub fn validate_candidate(c: &CandidateWitness) -> Result<(), String> {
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

/// Emit a frozen Lean certificate proving every mutant transition, the first
/// baseline divergence, and the vault invariant violation.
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
        "import ZkGadgets.Butterfly.Erc4626Vault\nimport ZkGadgets.Audit\nopen Butterfly.Erc4626Vault\nset_option maxRecDepth 10000\nset_option maxHeartbeats 2000000\ntheorem erc4626Witness :\n  {} := by decide\n#audit_axioms erc4626Witness\n#eval IO.println \"BUTTERFLY_ERC4626_CHECKED_WITNESS_V1\"\n",
        propositions.join(" ∧\n  ")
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
    fs::read_to_string(&out_path).map_err(|e| e.to_string())
}

impl LeanChecker {
    fn verify_source(&self, variant: Mutation, source: String, summary: &str) -> CheckResult {
        let run = || -> Result<Evidence, String> {
            use sha2::{Digest, Sha256};
            let start = Instant::now();
            let deadline = start.checked_add(self.timeout).ok_or("invalid timeout")?;
            fs::create_dir_all(&self.output_dir).map_err(|e| e.to_string())?;
            let dir = loop {
                let dir = self.output_dir.join(format!(
                    "erc4626-{}-{}-{}",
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
                ("ZkGadgets/Butterfly/Erc4626Vault.lean", "Erc4626Vault.lean"),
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
                    "ZkGadgets.Butterfly.Erc4626Vault",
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
            if !stdout
                .lines()
                .any(|l| l == "BUTTERFLY_ERC4626_CHECKED_WITNESS_V1")
            {
                return Err(format!(
                    "Lean acceptance receipt missing; evidence {}",
                    dir.display()
                ));
            }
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
                    "Trusted local Lean/Lake project and fixed emitter; kernel-audited without custom axioms"
                        .into(),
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

impl WitnessChecker for LeanChecker {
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
        let theorem = match variant {
            Mutation::Baseline => "baseline_safe",
            Mutation::StrictDepositFloor => "strictDepositFloor_safe",
            Mutation::UnreachableFlashBonus => "unreachableFlashBonus_safe",
            _ => {
                return CheckResult::Unavailable(
                    "No independent safety theorem for this variant".into(),
                )
            }
        };
        let source = format!(
            "import ZkGadgets.Butterfly.Erc4626Vault\nimport ZkGadgets.Audit\nopen Butterfly.Erc4626Vault\ntheorem erc4626Safety (actions : List Action) (t : State) : execute {} actions = some t → invariant t := {}\n#audit_axioms erc4626Safety\n#eval IO.println \"BUTTERFLY_ERC4626_CHECKED_WITNESS_V1\"\n",
            variant.lean(),
            theorem
        );
        self.verify_source(
            variant,
            source,
            "Lean checked universal vault safety using a separate safety theorem, not search absence",
        )
    }
}

#[derive(Clone, Copy)]
pub struct VaultInvariantClaim;

impl Claim for VaultInvariantClaim {
    type Subject = Mutation;
    fn kind(&self) -> &'static str {
        "erc4626-vault-invariant"
    }
    fn describe(&self) -> String {
        "Every reachable ERC-4626 vault state preserves asset conservation, exact share accounting, and 1:1+ vault solvency"
            .into()
    }
}

pub struct VaultMutationCorpus;

impl Corpus<VaultInvariantClaim> for VaultMutationCorpus {
    fn negatives(&self) -> Vec<Instance<VaultInvariantClaim>> {
        instances(true)
    }
    fn positives(&self) -> Vec<Instance<VaultInvariantClaim>> {
        instances(false)
    }
    fn version(&self) -> &str {
        "butterfly-erc4626-v1"
    }
}

fn instances(harmful: bool) -> Vec<Instance<VaultInvariantClaim>> {
    Mutation::ALL
        .into_iter()
        .filter(|v| (v.expected() == Expected::Harmful) == harmful)
        .map(|v| Instance {
            id: v.as_str().into(),
            claim: VaultInvariantClaim,
            subject: v,
        })
        .collect()
}

fn adjudicate_result(
    checker: &impl WitnessChecker,
    variant: Mutation,
    result: &SearchResult,
) -> (Outcome, &'static str) {
    if result.candidate.is_none()
        && !matches!(
            variant,
            Mutation::Baseline | Mutation::StrictDepositFloor | Mutation::UnreachableFlashBonus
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

pub struct VaultOracle<C> {
    pub checker: C,
    pub budget: SearchBudget,
}

impl<C: WitnessChecker> Oracle<VaultInvariantClaim> for VaultOracle<C> {
    fn adjudicate(&self, _: &VaultInvariantClaim, subject: &Mutation) -> Outcome {
        adjudicate_result(&self.checker, *subject, &search(*subject, self.budget)).0
    }
}

#[derive(Serialize)]
pub struct CaseReport {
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
pub struct EvaluationReport {
    pub schema_version: u32,
    pub corpus_version: &'static str,
    pub budget: SearchBudget,
    pub cases: Vec<CaseReport>,
    pub checked_witnesses: usize,
    pub harmful_total: usize,
    pub safe_false_accusations: usize,
    pub safe_total: usize,
    pub limitations: Vec<&'static str>,
}

/// Corpus labels measure results after checking; they never decide an outcome.
pub fn evaluate(checker: &impl WitnessChecker, budget: SearchBudget) -> EvaluationReport {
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
    impl Oracle<VaultInvariantClaim> for Cached<'_> {
        fn adjudicate(&self, _: &VaultInvariantClaim, s: &Mutation) -> Outcome {
            self.0
                .iter()
                .find(|(v, _, _, _, _)| v == s)
                .unwrap()
                .2
                .clone()
        }
    }

    let measurement = scribe_core::validate(&Cached(&raw), &VaultMutationCorpus);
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
            |(variant, search, outcome, verification_status, verifier_elapsed_ms)| CaseReport {
                variant,
                expected: variant.expected(),
                original_rule: Mutation::Baseline.description(),
                mutant_rule: variant.description(),
                search,
                verification_status,
                verifier_elapsed_ms,
                verdict: Verdict::new(outcome, Discrimination::Measured(measurement.clone())),
            },
        )
        .collect();

    EvaluationReport {
        schema_version: 1,
        corpus_version: "butterfly-erc4626-v1",
        budget,
        cases,
        checked_witnesses,
        harmful_total: 4,
        safe_false_accusations,
        safe_total: 3,
        limitations: vec![
            "Toy finite ERC-4626 model: balances and shares capped at 8; not evidence about deployed EVM contracts",
            "Search absence never proves safety; Accept requires a separate independently checked universal safety theorem",
            "BFS shortest witness is relative to this initial state and action alphabet and is not kernel-certified",
            "Only trusted fixed Lean templates run; local Lean toolchain, imports, emitter, and audit are in the trust boundary",
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn harmful_variants_have_valid_traces_and_safe_controls_do_not() {
        for variant in Mutation::ALL {
            let result = search(variant, SearchBudget::default());
            if variant.expected() == Expected::Harmful {
                let c = result
                    .candidate
                    .expect("planted ERC-4626 mutation must be reachable");
                validate_candidate(&c).unwrap();
                assert!(!c.states.last().unwrap().invariant());
                let cert = certificate_source(&c).unwrap();
                assert!(cert.contains("#audit_axioms erc4626Witness"));
                assert!(!cert.contains("native_decide"));
            } else {
                assert!(result.candidate.is_none(), "{variant:?} should be safe");
            }
        }
    }

    #[test]
    fn harmful_variants_violate_distinct_invariant_clauses() {
        let rr = search(Mutation::RoundingUpRedeem, SearchBudget::default())
            .candidate
            .unwrap();
        let rr_last = rr.states.last().unwrap();
        assert_eq!(rr_last.total_assets(), 8);
        assert_eq!(
            rr_last.alice_shares + rr_last.bob_shares,
            rr_last.total_shares
        );
        assert!(rr_last.total_shares > rr_last.vault_assets);

        let rd = search(Mutation::RoundingUpDeposit, SearchBudget::default())
            .candidate
            .unwrap();
        let rd_last = rd.states.last().unwrap();
        assert_eq!(rd_last.total_assets(), 8);
        assert_eq!(
            rd_last.alice_shares + rd_last.bob_shares,
            rd_last.total_shares
        );
        assert!(rd_last.total_shares > rd_last.vault_assets);

        let sg = search(Mutation::SolvencyGuardRelax, SearchBudget::default())
            .candidate
            .unwrap();
        let sg_last = sg.states.last().unwrap();
        assert_ne!(
            sg_last.alice_shares + sg_last.bob_shares,
            sg_last.total_shares
        );

        let re = search(Mutation::ReentrancyDoubleRedeem, SearchBudget::default())
            .candidate
            .unwrap();
        let re_last = re.states.last().unwrap();
        assert!(re_last.total_assets() != 8 || re_last.total_shares > re_last.vault_assets);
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
            let result = search(Mutation::RoundingUpRedeem, budget);
            assert_eq!(result.termination, expected);
            assert!(result.candidate.is_none());
        }
    }

    #[test]
    fn witness_tampering_is_rejected_before_emission() {
        let c = search(Mutation::RoundingUpRedeem, SearchBudget::default())
            .candidate
            .unwrap();
        let mut bad = c.clone();
        bad.states[1].alice_assets = 7;
        assert!(certificate_source(&bad).is_err());

        let mut bad = c.clone();
        bad.variant = Mutation::Baseline;
        assert!(certificate_source(&bad).is_err());

        let mut bad = c.clone();
        bad.baseline_divergence = 0;
        assert!(certificate_source(&bad).is_err());

        let mut bad = c;
        bad.states[0].external_assets = 9;
        assert!(certificate_source(&bad).is_err());
    }

    struct Unavailable;
    impl WitnessChecker for Unavailable {
        fn check(&self, _: &CandidateWitness) -> CheckResult {
            CheckResult::Unavailable("test unavailable".into())
        }
    }

    #[test]
    fn candidate_is_not_a_checked_refutation() {
        let report = evaluate(&Unavailable, SearchBudget::default());
        assert_eq!(report.checked_witnesses, 0);
        assert_eq!(report.safe_false_accusations, 0);
        assert!(report
            .cases
            .iter()
            .all(|c| matches!(c.verdict.outcome(), Outcome::Undetermined(_))));
    }

    #[test]
    fn depth_exhaustion_is_unknown_not_infrastructure_failure() {
        let report = evaluate(
            &Unavailable,
            SearchBudget {
                max_depth: 0,
                ..Default::default()
            },
        );
        for case in report
            .cases
            .iter()
            .filter(|c| c.expected == Expected::Harmful)
        {
            assert_eq!(case.verification_status, "not_attempted");
            assert!(matches!(case.verdict.outcome(), Outcome::Undetermined(_)));
        }
    }
}
