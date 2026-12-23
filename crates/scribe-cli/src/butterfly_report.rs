//! Static, dependency-free presentation of typed Butterfly evidence.
use butterfly::{Account, Action, CaseReport, EvaluationReport, Mutation};
use scribe_core::Outcome;
use std::{
    fmt::Write,
    path::{Component, Path},
};

fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

// Link only to existing regular evidence inside this output directory. Canonical
// containment rejects symlinks escaping it; encoding prevents URI interpretation.
fn evidence_href(root: &Path, path: &Path) -> Option<String> {
    let root = root.canonicalize().ok()?;
    let target = path.canonicalize().ok()?;
    if !target.is_file() {
        return None;
    }
    let relative = target.strip_prefix(root).ok()?;
    let mut encoded = Vec::new();
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return None;
        };
        let mut part = String::new();
        for byte in name.to_str()?.bytes() {
            if byte.is_ascii_alphanumeric() || b"-_.".contains(&byte) {
                part.push(byte as char);
            } else {
                write!(part, "%{byte:02X}").unwrap();
            }
        }
        encoded.push(part);
    }
    (!encoded.is_empty()).then(|| format!("./{}", encoded.join("/")))
}

fn status(case: &CaseReport) -> (&'static str, &'static str) {
    // Both the recorded verification mode and core verdict must agree.
    match (case.verification_status, case.verdict.outcome()) {
        ("checked_refutation", Outcome::Reject(_)) => ("refuted", "Checked counterexample"),
        ("checked_safe", Outcome::Accept(_)) => ("safe", "Checked conservation theorem"),
        ("unavailable", _) => ("unknown", "Verification unavailable"),
        ("rejected", _) => ("unknown", "Candidate rejected"),
        _ if case.search.candidate.is_some() => ("unknown", "Unverified candidate"),
        _ => ("unknown", "Unknown within search bounds"),
    }
}

fn action_label(action: &Action) -> String {
    let (kind, account, amount) = match action {
        Action::Issue { account, amount } => ("Issue to", account, amount),
        Action::Trade { account, amount } => ("Trade from", account, amount),
    };
    let name = match account {
        Account::Alice => "Alice",
        Account::Bob => "Bob",
    };
    format!("{kind} {name}: {amount}")
}

fn render_case(out: &mut String, case: &CaseReport, output_root: &Path) {
    let (class, label) = status(case);
    write!(
        out,
        "<section class=\"case\"><header><h2>{}</h2><span class=\"badge {}\">{}</span></header>",
        escape(case.variant.as_str()),
        class,
        label
    )
    .unwrap();
    write!(out, "<div class=\"rules\"><div><h3>Original rule</h3><p>{}</p></div><div><h3>Rule variant</h3><p>{}</p></div></div>",
        escape(case.original_rule), escape(case.mutant_rule)).unwrap();
    write!(
        out,
        "<p class=\"metrics\">Search: {} · {} states · {} edges · {} ms · verifier {} ms</p>",
        escape(&case.search.termination),
        case.search.stats.nodes,
        case.search.stats.edges,
        case.search.stats.elapsed_ms,
        case.verifier_elapsed_ms
    )
    .unwrap();
    if class == "safe" {
        out.push_str("<p>Accepted by an independently checked general conservation theorem, not by the absence of a search result.</p>");
    }
    if let Some(candidate) = &case.search.candidate {
        let candidate_path = output_root
            .join("candidates")
            .join(format!("{}.json", case.variant.as_str()));
        if let Some(href) = evidence_href(output_root, &candidate_path) {
            write!(
                out,
                "<p><a href=\"{}\">Candidate JSON — recheck with scribe butterfly verify</a></p>",
                escape(&href)
            )
            .unwrap();
        }
        write!(out, "<h3>{} trace · {} actions</h3><p>Initial total: 8. All accounts, including reserve and fees, are counted.</p>",
            if class == "refuted" { "Checked" } else { "Candidate" }, candidate.actions.len()).unwrap();
        out.push_str("<div class=\"table-wrap\"><table><caption>State after each action. Highlight marks the first baseline divergence.</caption><thead><tr><th>Step</th><th>Action</th><th>Reserve</th><th>Alice</th><th>Bob</th><th>Treasury</th><th>Total</th></tr></thead><tbody>");
        for (index, state) in candidate.states.iter().enumerate() {
            let action = index
                .checked_sub(1)
                .and_then(|i| candidate.actions.get(i))
                .map(action_label)
                .unwrap_or_else(|| "Initial state".into());
            let divergence = index > 0 && index - 1 == candidate.baseline_divergence;
            let total = u64::from(state.reserve)
                + u64::from(state.alice)
                + u64::from(state.bob)
                + u64::from(state.treasury);
            write!(out, "<tr{}><td>{}</td><td>{}{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}{}</td></tr>",
                if divergence { " class=\"divergence\"" } else { "" }, index, escape(&action),
                if divergence { " — first divergence" } else { "" }, state.reserve, state.alice, state.bob, state.treasury, total,
                if total != 8 { " (violates conservation)" } else { "" }).unwrap();
        }
        out.push_str("</tbody></table></div>");
        let i = candidate.baseline_divergence;
        if let (Some(state), Some(action)) = (candidate.states.get(i), candidate.actions.get(i)) {
            let baseline = butterfly::step(Mutation::Baseline, *state, *action);
            let outcome = baseline
                .map(|next| {
                    format!(
                        "permits a different next state: reserve {}, Alice {}, Bob {}, treasury {}",
                        next.reserve, next.alice, next.bob, next.treasury
                    )
                })
                .unwrap_or_else(|| "rejects the action".into());
            write!(
                out,
                "<p><strong>Baseline at action {}:</strong> {}.</p>",
                i + 1,
                escape(&outcome)
            )
            .unwrap();
        }
        if class != "refuted" {
            out.push_str("<p class=\"caution\">This trace is a search proposal. It is not an accepted counterexample.</p>");
        }
    } else if class != "safe" {
        out.push_str("<p>No checked witness is available. This is not a proof of safety.</p>");
    }
    let (summary, details): (&str, &[String]) = match case.verdict.outcome() {
        Outcome::Accept(e) => (&e.summary, &e.details),
        Outcome::Reject(e) => (&e.summary, &e.details),
        Outcome::Undetermined(e) => (&e.summary, &[]),
    };
    write!(
        out,
        "<details><summary>Verification evidence</summary><p>{}</p><ul>",
        escape(summary)
    )
    .unwrap();
    for detail in details {
        // Recognized fixed metadata labels only; never interpret arbitrary text as a URL.
        let path = detail
            .strip_prefix("certificate: ")
            .or_else(|| detail.strip_prefix("source SHA-256 manifest: "));
        if let Some(href) = path.and_then(|p| evidence_href(output_root, Path::new(p))) {
            write!(
                out,
                "<li><a href=\"{}\">{}</a></li>",
                escape(&href),
                escape(detail)
            )
            .unwrap();
        } else {
            write!(out, "<li>{}</li>", escape(detail)).unwrap();
        }
    }
    out.push_str("</ul></details></section>");
}

/// Render a report without scripts, remote resources, or reading evidence contents.
/// `output_root` bounds optional local evidence links; it does not validate proofs.
pub fn render(report: &EvaluationReport, output_root: &Path) -> String {
    let mut out = String::from(
        r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'"><title>Butterfly — checked rule-change experiment</title><style>
:root{color-scheme:light;--ink:#182537;--muted:#526176;--border:#dbe2eb}*{box-sizing:border-box}body{margin:0;background:#f4f6f9;color:var(--ink);font:16px/1.55 system-ui,sans-serif}main{max-width:1100px;margin:auto;padding:32px 20px 64px}h1{font-size:2.4rem;line-height:1.15}h2{font-size:1.25rem;margin:0}h3{font-size:1rem;margin:0 0 8px}p{margin:10px 0}.intro{max-width:850px}.eyebrow{font-size:.8rem;letter-spacing:.12em;text-transform:uppercase}.case{margin:24px 0;background:white;border:1px solid var(--border);border-radius:12px;padding:24px}header{display:flex;justify-content:space-between;gap:16px;align-items:center}.badge{font-size:.8rem;font-weight:650;padding:5px 10px;border-radius:6px}.refuted{background:#ffe2dc;color:#852a1a}.safe{background:#dff3e8;color:#17593b}.unknown{background:#fff0ca;color:#75520b}.rules{display:grid;grid-template-columns:1fr 1fr;gap:18px;margin-top:20px}.rules>div{background:#f4f6f9;padding:16px;border-radius:8px}.metrics{font-size:.85rem;color:var(--muted)}.table-wrap{overflow-x:auto}table{width:100%;border-collapse:collapse;font-size:.85rem;margin-top:12px}caption{text-align:left;color:var(--muted);padding-bottom:8px}th,td{text-align:left;padding:10px;border-bottom:1px solid var(--border)}th{background:#edf1f6}.divergence{background:#fff0ca}.caution{font-weight:650}details{margin-top:16px;font-size:.85rem}summary{cursor:pointer}li{overflow-wrap:anywhere}a{color:#174c92}.summary{padding:16px;background:#e9eef6;border-radius:8px}@media(max-width:650px){.rules{grid-template-columns:1fr}header{align-items:flex-start;flex-direction:column}.case{padding:16px}h1{font-size:1.9rem}}@media print{body{background:white}.case{break-inside:avoid}details{display:block}}
</style></head><body><main><p class="eyebrow">Scribe / Butterfly</p><h1>A changed rule.<br>A checked counterexample.</h1><p class="intro">A finite resource-trading experiment. Search proposes traces; Lean checks the exact rule variant, every transition, conservation violation, and baseline divergence. Safety labels require a separate general theorem.</p>"#,
    );
    // Summary counts come from consistent case verdicts, not merely labels.
    let checked = report
        .cases
        .iter()
        .filter(|c| status(c).0 == "refuted")
        .count();
    let safe = report
        .cases
        .iter()
        .filter(|c| status(c).0 == "safe")
        .count();
    write!(out, "<p class=\"summary\"><strong>{checked} checked counterexamples · {safe} checked conservation theorems</strong><br>{} safe-control false accusations. Corpus: {}.</p>", report.safe_false_accusations, escape(report.corpus_version)).unwrap();
    write!(out, "<p class=\"metrics\">Per-variant search bounds: depth {}, states {}, edges {}, time {} seconds. No API calls. Trace length and bounded search are observations, not certified minimality claims.</p>", report.budget.max_depth, report.budget.max_nodes, report.budget.max_edges, report.budget.max_duration.as_secs_f64()).unwrap();
    for case in &report.cases {
        render_case(&mut out, case, output_root);
    }
    out.push_str("<footer><h2>Scope and limits</h2><ul>");
    for limitation in &report.limitations {
        write!(out, "<li>{}</li>", escape(limitation)).unwrap();
    }
    out.push_str("</ul><p>Unknown within a budget never means safe. This report presents local evidence; it is not itself an independently verified receipt.</p></footer></main></body></html>");
    out
}

const REPORT_CSS: &str = r#":root{color-scheme:light;--ink:#182537;--muted:#526176;--border:#dbe2eb}*{box-sizing:border-box}body{margin:0;background:#f4f6f9;color:var(--ink);font:16px/1.55 system-ui,sans-serif}main{max-width:1100px;margin:auto;padding:32px 20px 64px}h1{font-size:2.4rem;line-height:1.15}h2{font-size:1.25rem;margin:0}h3{font-size:1rem;margin:0 0 8px}p{margin:10px 0}.intro{max-width:850px}.eyebrow{font-size:.8rem;letter-spacing:.12em;text-transform:uppercase}.case{margin:24px 0;background:white;border:1px solid var(--border);border-radius:12px;padding:24px}header{display:flex;justify-content:space-between;gap:16px;align-items:center}.badge{font-size:.8rem;font-weight:650;padding:5px 10px;border-radius:6px}.refuted{background:#ffe2dc;color:#852a1a}.safe{background:#dff3e8;color:#17593b}.unknown{background:#fff0ca;color:#75520b}.rules{display:grid;grid-template-columns:1fr 1fr;gap:18px;margin-top:20px}.rules>div{background:#f4f6f9;padding:16px;border-radius:8px}.metrics{font-size:.85rem;color:var(--muted)}.table-wrap{overflow-x:auto}table{width:100%;border-collapse:collapse;font-size:.85rem;margin-top:12px}caption{text-align:left;color:var(--muted);padding-bottom:8px}th,td{text-align:left;padding:10px;border-bottom:1px solid var(--border)}th{background:#edf1f6}.divergence{background:#fff0ca}.caution{font-weight:650}details{margin-top:16px;font-size:.85rem}summary{cursor:pointer}li{overflow-wrap:anywhere}a{color:#174c92}.summary{padding:16px;background:#e9eef6;border-radius:8px}.alarm{padding:16px;background:#ffe2dc;color:#852a1a;border-radius:8px;font-weight:650}@media(max-width:650px){.rules{grid-template-columns:1fr}header{align-items:flex-start;flex-direction:column}.case{padding:16px}h1{font-size:1.9rem}}@media print{body{background:white}.case{break-inside:avoid}details{display:block}}"#;

fn generic_status(
    verification_status: &str,
    outcome: &Outcome,
    has_candidate: bool,
) -> (&'static str, &'static str) {
    match (verification_status, outcome) {
        ("checked_refutation", Outcome::Reject(_)) => ("refuted", "Checked counterexample"),
        ("checked_safe", Outcome::Accept(_)) => ("safe", "Checked safety theorem"),
        ("unavailable", _) => ("unknown", "Verification unavailable"),
        ("rejected", _) => ("unknown", "Candidate rejected"),
        _ if has_candidate => ("unknown", "Unverified candidate"),
        _ => ("unknown", "Unknown within search bounds"),
    }
}

fn render_evidence_details(out: &mut String, outcome: &Outcome, output_root: &Path) {
    let (summary, details): (&str, &[String]) = match outcome {
        Outcome::Accept(e) => (&e.summary, &e.details),
        Outcome::Reject(e) => (&e.summary, &e.details),
        Outcome::Undetermined(e) => (&e.summary, &[]),
    };
    write!(
        out,
        "<details><summary>Verification evidence</summary><p>{}</p><ul>",
        escape(summary)
    )
    .unwrap();
    for detail in details {
        let path = detail
            .strip_prefix("certificate: ")
            .or_else(|| detail.strip_prefix("source SHA-256 manifest: "));
        if let Some(href) = path.and_then(|p| evidence_href(output_root, Path::new(p))) {
            write!(
                out,
                "<li><a href=\"{}\">{}</a></li>",
                escape(&href),
                escape(detail)
            )
            .unwrap();
        } else {
            write!(out, "<li>{}</li>", escape(detail)).unwrap();
        }
    }
    out.push_str("</ul></details>");
}

fn solana_account_name(account: butterfly::solana_vault::Account) -> &'static str {
    match account {
        butterfly::solana_vault::Account::Alice => "Alice",
        butterfly::solana_vault::Account::Bob => "Bob",
    }
}

fn solana_action_label(action: &butterfly::solana_vault::Action) -> String {
    use butterfly::solana_vault::Action;
    match *action {
        Action::MintTo {
            signer,
            recipient,
            amount,
        } => format!(
            "MintTo(signer={}, to={}, amount={amount})",
            solana_account_name(signer),
            solana_account_name(recipient)
        ),
        Action::Transfer {
            signer,
            from,
            to,
            amount,
        } => format!(
            "Transfer(signer={}, from={}, to={}, amount={amount})",
            solana_account_name(signer),
            solana_account_name(from),
            solana_account_name(to)
        ),
        Action::SweepFee {
            signer,
            recipient,
            amount,
        } => format!(
            "SweepFee(signer={}, to={}, amount={amount})",
            solana_account_name(signer),
            solana_account_name(recipient)
        ),
    }
}

/// Render a static HTML report for the Solana Vault Butterfly domain.
pub(crate) fn render_solana(
    report: &butterfly::solana_vault::SolanaEvaluationReport,
    output_root: &Path,
) -> String {
    let mut out = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'\"><title>Butterfly / Solana Vault — checked rule-change experiment</title><style>{REPORT_CSS}</style></head><body><main><p class=\"eyebrow\">Scribe / Butterfly · Solana Vault</p><h1>Solana Vault.<br>Checked exploit traces.</h1><p class=\"intro\">A bounded Solana SPL / Anchor vault model covering saturating_sub underflow, duplicate mutable account aliasing (from == to), missing authority checks, and Token-2022 fee mismatches. Search proposes traces; Lean checks the exact mutation, every step, baseline divergence, and invariant failure.</p>"
    );
    let checked = report
        .cases
        .iter()
        .filter(|c| {
            generic_status(
                c.verification_status,
                c.verdict.outcome(),
                c.search.candidate.is_some(),
            )
            .0 == "refuted"
        })
        .count();
    let safe = report
        .cases
        .iter()
        .filter(|c| {
            generic_status(
                c.verification_status,
                c.verdict.outcome(),
                c.search.candidate.is_some(),
            )
            .0 == "safe"
        })
        .count();
    write!(
        out,
        "<p class=\"summary\"><strong>{checked} checked counterexamples · {safe} checked safety theorems</strong><br>{} safe-control false accusations. Corpus: {}.</p>",
        report.safe_false_accusations,
        escape(report.corpus_version)
    )
    .unwrap();
    for case in &report.cases {
        let (class, label) = generic_status(
            case.verification_status,
            case.verdict.outcome(),
            case.search.candidate.is_some(),
        );
        write!(
            out,
            "<section class=\"case\"><header><h2>{}</h2><span class=\"badge {}\">{}</span></header>",
            escape(case.variant.as_str()),
            class,
            label
        )
        .unwrap();
        write!(
            out,
            "<div class=\"rules\"><div><h3>Original rule</h3><p>{}</p></div><div><h3>Rule variant</h3><p>{}</p></div></div>",
            escape(case.original_rule),
            escape(case.mutant_rule)
        )
        .unwrap();
        write!(
            out,
            "<p class=\"metrics\">Search: {} · {} states · {} edges · {} ms · verifier {} ms</p>",
            escape(&case.search.termination),
            case.search.stats.nodes,
            case.search.stats.edges,
            case.search.stats.elapsed_ms,
            case.verifier_elapsed_ms
        )
        .unwrap();
        if let Some(candidate) = &case.search.candidate {
            let candidate_path = output_root
                .join("candidates")
                .join(format!("{}.json", case.variant.as_str()));
            if let Some(href) = evidence_href(output_root, &candidate_path) {
                write!(
                    out,
                    "<p><a href=\"{}\">Candidate JSON — recheck with scribe butterfly verify --domain solana-vault</a></p>",
                    escape(&href)
                )
                .unwrap();
            }
            write!(
                out,
                "<h3>{} trace · {} instructions</h3><div class=\"table-wrap\"><table><thead><tr><th>Step</th><th>Instruction</th><th>Reserve</th><th>Alice</th><th>Bob</th><th>Fee Vault</th><th>Unauth Drain</th><th>Total</th></tr></thead><tbody>",
                if class == "refuted" { "Checked" } else { "Candidate" },
                candidate.actions.len()
            )
            .unwrap();
            for (index, state) in candidate.states.iter().enumerate() {
                let action = index
                    .checked_sub(1)
                    .and_then(|i| candidate.actions.get(i))
                    .map(solana_action_label)
                    .unwrap_or_else(|| "Initial state".into());
                let divergence = index > 0 && index - 1 == candidate.baseline_divergence;
                let total = state.total();
                let violation = if !state.invariant() {
                    " (violates invariant)"
                } else {
                    ""
                };
                write!(
                    out,
                    "<tr{}><td>{}</td><td>{}{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}{}</td></tr>",
                    if divergence { " class=\"divergence\"" } else { "" },
                    index,
                    escape(&action),
                    if divergence { " — first divergence" } else { "" },
                    state.vault_reserve,
                    state.alice,
                    state.bob,
                    state.fee_vault,
                    state.unauthorized_drain,
                    total,
                    violation
                )
                .unwrap();
            }
            out.push_str("</tbody></table></div>");
        }
        render_evidence_details(&mut out, case.verdict.outcome(), output_root);
        out.push_str("</section>");
    }
    out.push_str("<footer><h2>Scope and limits</h2><ul>");
    for limitation in &report.limitations {
        write!(out, "<li>{}</li>", escape(limitation)).unwrap();
    }
    out.push_str("</ul></footer></main></body></html>");
    out
}

fn erc4626_account_name(account: butterfly::erc4626::Account) -> &'static str {
    match account {
        butterfly::erc4626::Account::Alice => "Alice",
        butterfly::erc4626::Account::Bob => "Bob",
    }
}

fn erc4626_action_label(action: &butterfly::erc4626::Action) -> String {
    use butterfly::erc4626::Action;
    match *action {
        Action::Fund { user, amount } => format!("Fund({}, {amount})", erc4626_account_name(user)),
        Action::Deposit { user, assets } => {
            format!("Deposit({}, {assets})", erc4626_account_name(user))
        }
        Action::Redeem { user, shares } => {
            format!("Redeem({}, {shares})", erc4626_account_name(user))
        }
        Action::Donate { user, assets } => {
            format!("Donate({}, {assets})", erc4626_account_name(user))
        }
    }
}

/// Render a static HTML report for the Ethereum ERC-4626 Vault Butterfly domain.
pub(crate) fn render_erc4626(
    report: &butterfly::erc4626::EvaluationReport,
    output_root: &Path,
) -> String {
    let mut out = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'\"><title>Butterfly / Ethereum ERC-4626 — checked rule-change experiment</title><style>{REPORT_CSS}</style></head><body><main><p class=\"eyebrow\">Scribe / Butterfly · Ethereum ERC-4626</p><h1>ERC-4626 Vault.<br>Checked rounding &amp; solvency exploits.</h1><p class=\"intro\">A bounded Ethereum ERC-4626 tokenized vault model covering ceiling-rounding bugs on deposit and redeem, relaxed share-solvency guards, and reentrancy double-redemption. Search proposes traces; Lean checks every step, baseline divergence, and invariant failure.</p>"
    );
    let checked = report
        .cases
        .iter()
        .filter(|c| {
            generic_status(
                c.verification_status,
                c.verdict.outcome(),
                c.search.candidate.is_some(),
            )
            .0 == "refuted"
        })
        .count();
    let safe = report
        .cases
        .iter()
        .filter(|c| {
            generic_status(
                c.verification_status,
                c.verdict.outcome(),
                c.search.candidate.is_some(),
            )
            .0 == "safe"
        })
        .count();
    write!(
        out,
        "<p class=\"summary\"><strong>{checked} checked counterexamples · {safe} checked safety theorems</strong><br>{} safe-control false accusations. Corpus: {}.</p>",
        report.safe_false_accusations,
        escape(report.corpus_version)
    )
    .unwrap();
    for case in &report.cases {
        let (class, label) = generic_status(
            case.verification_status,
            case.verdict.outcome(),
            case.search.candidate.is_some(),
        );
        write!(
            out,
            "<section class=\"case\"><header><h2>{}</h2><span class=\"badge {}\">{}</span></header>",
            escape(case.variant.as_str()),
            class,
            label
        )
        .unwrap();
        write!(
            out,
            "<div class=\"rules\"><div><h3>Original rule</h3><p>{}</p></div><div><h3>Rule variant</h3><p>{}</p></div></div>",
            escape(case.original_rule),
            escape(case.mutant_rule)
        )
        .unwrap();
        write!(
            out,
            "<p class=\"metrics\">Search: {} · {} states · {} edges · {} ms · verifier {} ms</p>",
            escape(&case.search.termination),
            case.search.stats.nodes,
            case.search.stats.edges,
            case.search.stats.elapsed_ms,
            case.verifier_elapsed_ms
        )
        .unwrap();
        if let Some(candidate) = &case.search.candidate {
            let candidate_path = output_root
                .join("candidates")
                .join(format!("{}.json", case.variant.as_str()));
            if let Some(href) = evidence_href(output_root, &candidate_path) {
                write!(
                    out,
                    "<p><a href=\"{}\">Candidate JSON — recheck with scribe butterfly verify --domain evm-erc4626</a></p>",
                    escape(&href)
                )
                .unwrap();
            }
            write!(
                out,
                "<h3>{} trace · {} actions</h3><div class=\"table-wrap\"><table><thead><tr><th>Step</th><th>Action</th><th>External</th><th>Vault Assets</th><th>Total Shares</th><th>Alice (A/S)</th><th>Bob (A/S)</th><th>Total Assets</th></tr></thead><tbody>",
                if class == "refuted" { "Checked" } else { "Candidate" },
                candidate.actions.len()
            )
            .unwrap();
            for (index, state) in candidate.states.iter().enumerate() {
                let action = index
                    .checked_sub(1)
                    .and_then(|i| candidate.actions.get(i))
                    .map(erc4626_action_label)
                    .unwrap_or_else(|| "Initial state".into());
                let divergence = index > 0 && index - 1 == candidate.baseline_divergence;
                let total_assets = state.total_assets();
                let violation = if !state.invariant() {
                    " (violates invariant)"
                } else {
                    ""
                };
                write!(
                    out,
                    "<tr{}><td>{}</td><td>{}{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}/{}</td><td>{}/{}</td><td>{}{}</td></tr>",
                    if divergence { " class=\"divergence\"" } else { "" },
                    index,
                    escape(&action),
                    if divergence { " — first divergence" } else { "" },
                    state.external_assets,
                    state.vault_assets,
                    state.total_shares,
                    state.alice_assets,
                    state.alice_shares,
                    state.bob_assets,
                    state.bob_shares,
                    total_assets,
                    violation
                )
                .unwrap();
            }
            out.push_str("</tbody></table></div>");
        }
        render_evidence_details(&mut out, case.verdict.outcome(), output_root);
        out.push_str("</section>");
    }
    out.push_str("<footer><h2>Scope and limits</h2><ul>");
    for limitation in &report.limitations {
        write!(out, "<li>{}</li>", escape(limitation)).unwrap();
    }
    out.push_str("</ul></footer></main></body></html>");
    out
}

/// Render a self-contained static HTML calibration report for `scribe foundry calibrate`.
pub(crate) fn render_foundry(report: &oracle_foundry::FoundryCalibrationReport) -> String {
    let d = &report.discrimination;
    let mut out = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'\"><title>Scribe / Foundry Oracle Calibration</title><style>{REPORT_CSS}</style></head><body><main><p class=\"eyebrow\">Scribe / Foundry Calibration</p><h1>Your tests are green.<br>Can they catch a bug?</h1><p class=\"intro\">Scribe wraps Foundry (<code>forge test</code>) as a calibrated oracle and measures its discrimination against planted Solidity mutants and safe controls. Compile errors and timeouts remain UNDETERMINED, never false catches.</p>"
    );
    if d.has_escapes() {
        let escaped: Vec<&str> = d.escaped.iter().map(|id| id.0.as_str()).collect();
        write!(
            out,
            "<p class=\"alarm\">ESCAPE ALARM: {} harmful mutant(s) passed <code>forge test</code> green: {}</p>",
            escaped.len(),
            escape(&escaped.join(", "))
        )
        .unwrap();
    }
    write!(
        out,
        "<p class=\"summary\"><strong>{}/{} harmful mutants caught · {}/{} safe controls accepted</strong><br>Escaped negatives: {}. Corpus: {}.</p>",
        d.negatives_caught,
        d.negatives_total,
        d.positives_accepted,
        d.positives_total,
        d.escaped.len(),
        escape(&report.corpus_version)
    )
    .unwrap();
    for case in &report.cases {
        let (class, badge) = match (case.expected_harmful, case.verdict.outcome()) {
            (true, Outcome::Accept(_)) => ("refuted", "ESCAPE ALARM"),
            (true, Outcome::Reject(_)) => ("safe", "Caught by forge test"),
            (false, Outcome::Accept(_)) => ("safe", "Safe control accepted"),
            (false, Outcome::Reject(_)) => ("refuted", "Safe control rejected"),
            (_, Outcome::Undetermined(_)) => ("unknown", "Undetermined"),
        };
        let role = if case.expected_harmful {
            "Harmful mutant (expected REJECT)"
        } else {
            "Safe control (expected ACCEPT)"
        };
        write!(
            out,
            "<section class=\"case\"><header><h2>{}</h2><span class=\"badge {}\">{}</span></header><p class=\"metrics\">{} · {} ms</p><p>{}</p>",
            escape(&case.id),
            class,
            badge,
            role,
            case.elapsed_ms,
            escape(&case.description)
        )
        .unwrap();
        let (summary, details): (&str, &[String]) = match case.verdict.outcome() {
            Outcome::Accept(e) => (&e.summary, &e.details),
            Outcome::Reject(e) => (&e.summary, &e.details),
            Outcome::Undetermined(e) => (&e.summary, &[]),
        };
        write!(
            out,
            "<details open><summary>Forge oracle outcome</summary><p>{}</p><ul>",
            escape(summary)
        )
        .unwrap();
        for detail in details {
            write!(out, "<li><code>{}</code></li>", escape(detail)).unwrap();
        }
        out.push_str("</ul></details></section>");
    }
    out.push_str("</main></body></html>");
    out
}

/// Render a self-contained static HTML calibration report for `scribe cargo calibrate`.
pub(crate) fn render_cargo(report: &oracle_cargo::CargoCalibrationReport) -> String {
    let d = &report.discrimination;
    let mut out = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'\"><title>Scribe / Cargo Mutation Calibration</title><style>{REPORT_CSS}</style></head><body><main><p class=\"eyebrow\">Scribe / Cargo Calibration</p><h1>Your tests are green.<br>Can they catch a bug?</h1><p class=\"intro\">Scribe wraps Rust (<code>cargo test</code>) as a mutation-calibrated oracle and measures its discrimination against planted cryptographic/semantic mutants and safe controls. Compile errors, zero-test runs, and timeouts remain UNDETERMINED, never false catches.</p>"
    );
    if d.has_escapes() {
        let escaped: Vec<&str> = d.escaped.iter().map(|id| id.0.as_str()).collect();
        write!(
            out,
            "<p class=\"alarm\">ESCAPE ALARM: {} harmful mutant(s) passed <code>cargo test</code> green: {}</p>",
            escaped.len(),
            escape(&escaped.join(", "))
        )
        .unwrap();
    }
    write!(
        out,
        "<p class=\"summary\"><strong>{}/{} harmful mutants caught · {}/{} safe controls accepted</strong><br>Escaped negatives: {}. Corpus: {}.</p>",
        d.negatives_caught,
        d.negatives_total,
        d.positives_accepted,
        d.positives_total,
        d.escaped.len(),
        escape(&report.corpus_version)
    )
    .unwrap();
    for case in &report.cases {
        let (class, badge) = match (case.expected_harmful, case.verdict.outcome()) {
            (true, Outcome::Accept(_)) => ("refuted", "ESCAPE ALARM"),
            (true, Outcome::Reject(_)) => ("safe", "Caught by cargo test"),
            (false, Outcome::Accept(_)) => ("safe", "Safe control accepted"),
            (false, Outcome::Reject(_)) => ("refuted", "Safe control rejected"),
            (_, Outcome::Undetermined(_)) => ("unknown", "Undetermined"),
        };
        let role = if case.expected_harmful {
            "Harmful mutant (expected REJECT)"
        } else {
            "Safe control (expected ACCEPT)"
        };
        write!(
            out,
            "<section class=\"case\"><header><h2>{}</h2><span class=\"badge {}\">{}</span></header><p class=\"metrics\">{} · {} ms</p><p>{}</p>",
            escape(&case.id),
            class,
            badge,
            role,
            case.elapsed_ms,
            escape(&case.description)
        )
        .unwrap();
        let (summary, details): (&str, &[String]) = match case.verdict.outcome() {
            Outcome::Accept(e) => (&e.summary, &e.details),
            Outcome::Reject(e) => (&e.summary, &e.details),
            Outcome::Undetermined(e) => (&e.summary, &[]),
        };
        write!(
            out,
            "<details open><summary>Cargo oracle outcome</summary><p>{}</p><ul>",
            escape(summary)
        )
        .unwrap();
        for detail in details {
            write!(out, "<li><code>{}</code></li>", escape(detail)).unwrap();
        }
        out.push_str("</ul></details></section>");
    }
    out.push_str("</main></body></html>");
    out
}

/// Render a self-contained static HTML report for `scribe workload calibrate`.
pub(crate) fn render_workload_calibration(
    report: &oracle_workload::FullWorkloadCalibrationReport,
) -> String {
    let naive = &report.numerical.naive_discrimination;
    let cal = &report.numerical.calibrated_discrimination;
    let sched = &report.scheduler_efficiency;
    let perf = &report.perf_discrimination;
    let mut out = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'\"><title>Scribe / ML Workload Validation</title><style>{REPORT_CSS}</style></head><body><main><p class=\"eyebrow\">Scribe / ML Workload Validation</p><h1>Numerical workload calibration</h1><p class=\"intro\">{} {}</p>",
        escape(report.scope),
        escape(report.scheduler_basis),
    );
    if !naive.escaped.is_empty() {
        write!(
            out,
            "<p class=\"alarm\">NAIVE CI ESCAPE ALARM: {}/{} harmful ML kernel defects silently passed <code>randn</code> + <code>allclose</code> green. Scribe's calibrated oracle caught {}/{} with {} false positives.</p>",
            naive.escaped.len(),
            naive.negatives_total,
            cal.negatives_caught,
            cal.negatives_total,
            cal.positives_total - cal.positives_accepted
        )
        .unwrap();
    }
    write!(
        out,
        "<p class=\"summary\"><strong>Numerical:</strong> Calibrated {}/{} caught, {}/{} safe accepted (vs. Naive {}/{} caught, {} escapes)<br><strong>Modeled scheduler savings:</strong> {} ms saved ({:.1}% compute reduction, {:.2}x signal/compute-sec gain)<br><strong>Statistical Perf Oracle:</strong> {}/{} regressions caught, {}/{} safe accepted, noisy-jitter control = <code>{}</code></p>",
        cal.negatives_caught,
        cal.negatives_total,
        cal.positives_accepted,
        cal.positives_total,
        naive.negatives_caught,
        naive.negatives_total,
        naive.escaped.len(),
        sched.compute_saved_ms,
        sched.compute_saved_pct,
        sched.signal_efficiency_gain,
        perf.negatives_caught,
        perf.negatives_total,
        perf.positives_accepted,
        perf.positives_total,
        escape(report.perf_noisy_jitter_outcome.tag())
    )
    .unwrap();
    out.push_str("<section class=\"case\"><h2>20-Mutant Numerical Calibration Matrix</h2><div class=\"table-wrap\"><table><thead><tr><th>Mutant</th><th>Kernel</th><th>Class</th><th>Naive (randn)</th><th>Calibrated</th><th>Trigger Regime</th><th>Worst Error / Non-Finite</th></tr></thead><tbody>");
    for entry in &report.numerical.entries {
        let row_class = if entry.escaped_naive {
            " class=\"divergence\""
        } else {
            ""
        };
        let naive_badge = if entry.escaped_naive {
            "<span class=\"badge refuted\">ESCAPED</span>"
        } else if !entry.expected_harmful {
            "<span class=\"badge safe\">SAFE ACCEPT</span>"
        } else {
            "<span class=\"badge safe\">CAUGHT</span>"
        };
        let cal_badge = if !entry.expected_harmful && entry.calibrated_outcome == "ACCEPT" {
            "<span class=\"badge safe\">SAFE ACCEPT</span>"
        } else if entry.expected_harmful && entry.calibrated_outcome == "REJECT" {
            "<span class=\"badge safe\">CAUGHT</span>"
        } else {
            "<span class=\"badge refuted\">ALARM</span>"
        };
        let regime = entry
            .calibrated_trigger_regime
            .map(|r| r.as_str())
            .unwrap_or("—");
        write!(
            out,
            "<tr{row_class}><td><code>{}</code></td><td>{}</td><td>{}</td><td>{naive_badge}</td><td>{cal_badge}</td><td><code>{}</code></td><td>abs {:.2e} · rel {:.2e} · NaN/Inf {}</td></tr>",
            escape(&entry.mutant_id),
            escape(entry.kernel.as_str()),
            escape(entry.bug_class.as_str()),
            escape(regime),
            entry.calibrated_worst_diff.max_abs_err,
            entry.calibrated_worst_diff.max_rel_err,
            entry.calibrated_worst_diff.non_finite_count
        )
        .unwrap();
    }
    out.push_str("</tbody></table></div></section></main></body></html>");
    out
}

/// Render a self-contained static HTML Triage Dossier for `scribe workload triage`.
pub(crate) fn render_workload_triage(dossier: &oracle_workload::triage::TriageDossier) -> String {
    use oracle_workload::triage::{PatchVerdict, TriageStatus};
    let (status_class, status_label) = match dossier.final_status {
        TriageStatus::Resolved => ("safe", "RESOLVED (FIXTURE)"),
        TriageStatus::Escalated => ("unknown", "ESCALATED"),
    };
    let mut out = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'\"><title>Scribe / Workload Triage Dossier</title><style>{REPORT_CSS}</style></head><body><main><p class=\"eyebrow\">Scribe / Workload Triage</p><h1>{}</h1><p>{}</p><p><span class=\"badge {status_class}\">{status_label}</span></p><p class=\"metrics\">Kernel: <code>{}</code> · Seal SHA-256: <code>{}</code></p>",
        escape(&dossier.incident_id),
        escape(dossier.scope.as_deref().unwrap_or("Scope unspecified")),
        escape(dossier.kernel.as_str()),
        escape(&dossier.sealed_sha256)
    );
    write!(
        out,
        "<section class=\"case\"><h2>Delta-Debugging Minimal Reproducer</h2><div class=\"rules\"><div><h3>Initial failing workload</h3><p>batch={}, seq_len={}, hidden_dim={}, block_size={}, ranks={} (<code>{}</code>)</p></div><div><h3>Minimized witness ({} evals · {:.1}x smaller)</h3><p>batch={}, seq_len={}, hidden_dim={}, block_size={}, ranks={} (<code>{}</code>)</p></div></div></section>",
        dossier.initial_case.shape.batch,
        dossier.initial_case.shape.seq_len,
        dossier.initial_case.shape.hidden_dim,
        dossier.initial_case.shape.block_size,
        dossier.initial_case.shape.ranks,
        escape(dossier.initial_case.regime.as_str()),
        dossier.shrink_trace.evaluations_spent,
        dossier.shrink_trace.volume_reduction_ratio(),
        dossier.minimal_repro.shape.batch,
        dossier.minimal_repro.shape.seq_len,
        dossier.minimal_repro.shape.hidden_dim,
        dossier.minimal_repro.shape.block_size,
        dossier.minimal_repro.shape.ranks,
        escape(dossier.minimal_repro.regime.as_str()),
    )
    .unwrap();
    for eval in &dossier.attempts {
        let (class, badge, detail) = match &eval.verdict {
            PatchVerdict::Accept { summary } => {
                ("safe", "ACCEPTED ATTEMPT".to_string(), summary.clone())
            }
            PatchVerdict::Reject {
                reason,
                alarm,
                details,
            } => (
                "refuted",
                format!("REJECTED ({alarm})"),
                format!("{reason:?}: {}", details.join("; ")),
            ),
            PatchVerdict::Escalate { reason, details } => (
                "unknown",
                "ESCALATED".to_string(),
                format!("{reason}: {}", details.join("; ")),
            ),
        };
        write!(
            out,
            "<section class=\"case\"><header><h2>{}</h2><span class=\"badge {class}\">{}</span></header><p><strong>Hypothesis:</strong> {}</p><p><strong>Patch diff:</strong> <code>{}</code></p><p><strong>Gate verdict:</strong> {}</p></section>",
            escape(&eval.attempt.patch_id),
            escape(&badge),
            escape(&eval.attempt.hypothesis),
            escape(&eval.attempt.diff_summary),
            escape(&detail)
        )
        .unwrap();
    }
    out.push_str("</main></body></html>");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use butterfly::{CandidateWitness, CheckResult, SearchBudget, WitnessChecker};
    struct Offline;
    impl WitnessChecker for Offline {
        fn check(&self, _: &CandidateWitness) -> CheckResult {
            CheckResult::Unavailable("<script>alert('x')</script> & \"unavailable\"".into())
        }
    }
    #[test]
    fn escapes_dynamic_text_and_keeps_candidates_unverified() {
        let report = butterfly::evaluate(&Offline, SearchBudget::default());
        let html = render(&report, Path::new("/nonexistent"));
        assert!(!html.contains("<script>"));
        assert!(html.contains("&lt;script&gt;"));
        assert!(html.contains("Verification unavailable"));
        assert!(!html.contains("class=\"badge refuted\""));
        assert!(html.contains("first divergence"));
        assert!(html.contains("rejects the action"));
        assert!(html.contains("not an accepted counterexample"));
        assert!(html.contains("0 checked counterexamples"));
    }
    #[test]
    fn safe_status_requires_matching_core_acceptance() {
        let mut report = butterfly::evaluate(&Offline, SearchBudget::default());
        report.cases[0].verification_status = "checked_safe";
        assert!(!render(&report, Path::new("/nonexistent")).contains("class=\"badge safe\""));
        let discrimination = report.cases[0].verdict.discrimination().clone();
        report.cases[0].verdict = scribe_core::Verdict::new(
            Outcome::Accept(scribe_core::Evidence {
                summary: "Checked general theorem".into(),
                details: vec![],
            }),
            discrimination,
        );
        let html = render(&report, Path::new("/nonexistent"));
        assert!(html.contains("class=\"badge safe\""));
        assert!(html.contains("not by the absence of a search result"));
        assert!(html.contains("1 checked conservation theorems"));
    }

    #[test]
    fn evidence_links_are_contained_and_uri_encoded() {
        let root = std::env::temp_dir().join(format!("butterfly-html-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("a #\".lean");
        std::fs::write(&path, "fixture").unwrap();
        assert_eq!(
            evidence_href(&root, &path),
            Some("./a%20%23%22.lean".into())
        );
        assert_eq!(evidence_href(&root, Path::new("/etc/hosts")), None);
        assert_eq!(evidence_href(&root, &root.join("../absent")), None);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
    #[test]
    fn escaping_covers_attribute_delimiters() {
        assert_eq!(escape("<&>\"'"), "&lt;&amp;&gt;&quot;&#39;");
    }

    #[test]
    fn render_cargo_escapes_dynamic_text_and_includes_csp() {
        let disc = scribe_core::DiscriminationReport {
            corpus_version: "xss-<script>".into(),
            negatives_caught: 0,
            negatives_total: 1,
            escaped: vec!["<img onerror=1>".into()],
            positives_accepted: 1,
            positives_total: 1,
        };
        let report = oracle_cargo::CargoCalibrationReport {
            schema_version: 1,
            corpus_version: disc.corpus_version.clone(),
            discrimination: disc.clone(),
            cases: vec![oracle_cargo::MutantCaseReport {
                id: "<img onerror=1>".into(),
                description: "<b>desc</b>".into(),
                expected_harmful: true,
                elapsed_ms: 42,
                verdict: scribe_core::Verdict::new(
                    Outcome::Accept(scribe_core::Evidence {
                        summary: "<script>alert(1)</script>".into(),
                        details: vec!["detail & \"quote\"".into()],
                    }),
                    scribe_core::Discrimination::Measured(disc),
                ),
            }],
        };
        let html = render_cargo(&report);
        assert!(html.contains("Content-Security-Policy"));
        assert!(!html.contains("<script>"));
        assert!(!html.contains("<img onerror=1>"));
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(html.contains("ESCAPE ALARM"));
    }
}
