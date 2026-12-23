//! Authenticate a collector statement. No code, key or freshness policy comes from the bundle.
use super::{
    accept, digest, exit_code, read, reject, report_check, unknown, Manifest, Measurements, Outcome,
};
use clap::Args;
use ring::signature::{UnparsedPublicKey, ED25519};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const DOMAIN: &[u8] = b"scribe/worker-capture/v1\0";

#[derive(Args)]
pub(super) struct Policy {
    /// Reviewer-pinned Ed25519 public key (lowercase hex).
    #[arg(long, requires = "challenge")]
    collector_key: Option<PathBuf>,
    /// Original challenge held by the reviewer, outside the evidence directory.
    #[arg(long, requires = "collector_key")]
    challenge: Option<PathBuf>,
    /// Repeatable historical review. Makes no current freshness claim.
    #[arg(long, requires = "challenge", conflicts_with = "replay_dir")]
    archive: bool,
    /// Consume a fresh challenge once in this existing private directory.
    #[arg(long, requires = "challenge")]
    replay_dir: Option<PathBuf>,
}

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Code {
    collect_worker: String,
    capture_worker: String,
    inference_worker: String,
    reservation_trace: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Challenge {
    schema: String,
    nonce: String,
    signer_sha256: String,
    plan_sha256: String,
    code: Code,
    issued_ms: u64,
    expires_ms: u64,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Record {
    schema: String,
    signer_sha256: String,
    pub(super) challenge_sha256: String,
    code: Code,
    started_ms: u64,
    finished_ms: u64,
    pid: u32,
    system: String,
    machine: String,
    python: String,
    interpreter_sha256: String,
    torch: String,
}

fn hex(raw: &[u8], size: usize) -> bool {
    raw.len() == size * 2
        && raw
            .iter()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
}

fn decode<const N: usize>(bytes: &[u8]) -> Option<[u8; N]> {
    let raw = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    if !hex(raw, N) {
        return None;
    }
    let mut out = [0; N];
    for (n, pair) in out.iter_mut().zip(raw.chunks_exact(2)) {
        *n = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(out)
}

impl Record {
    fn matches(&self, c: &Challenge, m: &Manifest, data: Option<&Measurements>) -> bool {
        self.schema == "scribe-capture-v1"
            && c.schema == "scribe-challenge-v1"
            && hex(c.nonce.as_bytes(), 32)
            && c.expires_ms > c.issued_ms
            && c.expires_ms - c.issued_ms <= 86_400_000
            && c.issued_ms <= self.started_ms
            && self.started_ms <= self.finished_ms
            && self.finished_ms < c.expires_ms
            && self.pid != 0
            && [&self.system, &self.machine, &self.python, &self.torch]
                .iter()
                .all(|s| !s.trim().is_empty() && s.len() <= 128 && !s.chars().any(char::is_control))
            && self.code == c.code
            && [
                &self.interpreter_sha256,
                &self.code.collect_worker,
                &self.code.capture_worker,
                &self.code.inference_worker,
                &self.code.reservation_trace,
            ]
            .iter()
            .all(|s| hex(s.as_bytes(), 32))
            && m.worker_plan_sha256.as_ref() == Some(&c.plan_sha256)
            && data.and_then(|d| d.worker.as_ref()).is_some_and(|w| {
                w.runtime == self.torch && w.worker_sha256 == self.code.inference_worker
            })
    }
}

fn external(path: &Path, root: &Path) -> Result<PathBuf, String> {
    let p = path.canonicalize().map_err(|e| e.to_string())?;
    if p.starts_with(root) {
        return Err("reviewer inputs must be outside the package".into());
    }
    Ok(p)
}

// A crashed writer may burn a nonce. Never undo or reuse a partial marker.
fn consume(dir: &Path, nonce: &str, manifest: &str) -> io::Result<bool> {
    let mut file = match OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dir.join(format!("{nonce}.used")))
    {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
        Err(e) => return Err(e),
    };
    writeln!(file, "{manifest}")?;
    file.sync_all()?;
    fs::File::open(dir)?.sync_all()?;
    Ok(true)
}

fn first_use(
    dir: &Path,
    root: &Path,
    c: &Challenge,
    r: &Record,
    bytes: &[u8],
) -> Result<Outcome, String> {
    let dir = external(dir, root)?;
    let metadata = dir.metadata().map_err(|e| e.to_string())?;
    if !metadata.is_dir() {
        return Err("expected a replay directory".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err("replay directory must be private (0700)".into());
        }
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_millis();
    if now < u128::from(r.finished_ms) || now >= u128::from(c.expires_ms) {
        return Ok(reject("challenge expired or capture is in the future"));
    }
    Ok(
        if consume(&dir, &c.nonce, &digest(bytes)).map_err(|e| format!("replay ledger: {e}"))? {
            accept("first use in this reviewer ledger within the challenge window")
        } else {
            reject("challenge already consumed in this ledger")
        },
    )
}

impl Policy {
    pub(super) fn verify(
        &self,
        root: &Path,
        bytes: &[u8],
        m: &Manifest,
        data: Option<&Measurements>,
        prior: i32,
    ) -> Result<Option<(Value, i32)>, String> {
        let path = root.join("provenance.sig");
        let present = match path.symlink_metadata() {
            Ok(meta) if !meta.is_file() => return Err("signature must be a regular file".into()),
            Ok(_) => true,
            Err(e) if e.kind() == io::ErrorKind::NotFound => false,
            Err(e) => return Err(e.to_string()),
        };
        if !present && m.provenance.is_none() && self.collector_key.is_none() {
            return Ok(None);
        }
        let mut challenge = None;
        let mut fingerprint = None;
        let auth = match (&m.provenance, &self.collector_key, &self.challenge) {
            (None, _, _) => reject("missing collector record"),
            _ if !present => reject("missing detached signature"),
            (Some(r), Some(key), Some(request)) => {
                let public = decode::<32>(&read(&external(key, root)?).map_err(|e| e.to_string())?)
                    .ok_or("invalid reviewer public key")?;
                let raw = read(&external(request, root)?).map_err(|e| e.to_string())?;
                let c: Challenge =
                    serde_json::from_slice(&raw).map_err(|e| format!("challenge: {e}"))?;
                let id = digest(&public);
                let signature = read(&path).map_err(|e| e.to_string())?;
                let valid = decode::<64>(&signature).is_some_and(|sig| {
                    UnparsedPublicKey::new(&ED25519, public)
                        .verify(&[DOMAIN, bytes].concat(), &sig)
                        .is_ok()
                });
                let result = if !valid || id != c.signer_sha256 || id != r.signer_sha256 {
                    reject("signature or pinned collector key mismatch")
                } else if digest(&raw) != r.challenge_sha256 {
                    reject("different reviewer challenge")
                } else if data.is_none() {
                    unknown("signed manifest, measurements unavailable")
                } else if !r.matches(&c, m, data) {
                    reject("collector statement disagrees with challenge, time window or worker")
                } else {
                    accept("Ed25519 signature, challenge and execution record matched")
                };
                fingerprint = Some(id);
                challenge = Some(c);
                result
            }
            _ => unknown("supply --collector-key and --challenge from the reviewer"),
        };
        let mode = if self.archive {
            "archive"
        } else if self.replay_dir.is_some() {
            "live"
        } else {
            "unspecified"
        };
        let verified = exit_code(&auth) == 0;
        let fresh = match (&self.replay_dir, challenge.as_ref(), m.provenance.as_ref()) {
            _ if self.archive => unknown("historical review only, freshness unchecked"),
            (None, _, _) => unknown("choose --archive or --replay-dir"),
            (Some(dir), Some(c), Some(r)) if verified && prior == 0 => {
                first_use(dir, root, c, r, bytes)?
            }
            _ => unknown("challenge left unused because verification is incomplete or failed"),
        };
        let code = exit_code(&auth).max(if self.archive { 0 } else { exit_code(&fresh) });
        Ok(Some((
            json!({"mode":mode,"trusted_signer_sha256":fingerprint,"record":m.provenance,
            "authentication":report_check("ed25519_challenge",auth),
            "freshness":report_check("local_first_use",fresh)}),
            code,
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    #[test]
    fn live_policy_requires_private_storage_and_current_time() {
        use std::os::unix::fs::PermissionsExt;
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/worker/authenticated");
        let root = fixture.join("evidence").canonicalize().unwrap();
        let mut challenge: Challenge =
            serde_json::from_slice(&read(&fixture.join("challenge.json")).unwrap()).unwrap();
        let raw = read(&root.join("evidence.json")).unwrap();
        let manifest: Manifest = serde_json::from_slice(&raw).unwrap();
        let mut record = manifest.provenance.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let check = |ledger: &Path, c: &Challenge, r: &Record| {
            first_use(ledger, &root, c, r, &raw).map(|result| exit_code(&result))
        };
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
        assert!(check(dir.path(), &challenge, &record).is_err());
        assert!(check(&root, &challenge, &record).is_err());
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        record.finished_ms = u64::MAX;
        challenge.expires_ms = u64::MAX;
        assert_eq!(check(dir.path(), &challenge, &record), Ok(2));
        record.finished_ms = 1;
        challenge.expires_ms = 2;
        assert_eq!(check(dir.path(), &challenge, &record), Ok(2));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        challenge.expires_ms = u64::MAX;
        assert_eq!(check(dir.path(), &challenge, &record), Ok(0));
        assert_eq!(check(dir.path(), &challenge, &record), Ok(2));
    }

    #[test]
    fn concurrent_and_interrupted_consumption() {
        let dir = tempfile::tempdir().unwrap();
        let barrier = std::sync::Barrier::new(16);
        let count = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..16)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        consume(dir.path(), "nonce", "manifest").unwrap()
                    })
                })
                .collect();
            workers
                .into_iter()
                .map(|w| usize::from(w.join().unwrap()))
                .sum::<usize>()
        });
        assert_eq!(count, 1);
        fs::write(dir.path().join("pending.used"), "").unwrap();
        assert!(!consume(dir.path(), "pending", "other").unwrap());
    }
}
