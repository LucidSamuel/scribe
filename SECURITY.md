# Security

## Credentials

Offline demos and proof replay require no model key. For live runs, inject the
backend credential with your secret manager. The direct HTTP backends also
accept a path to a mounted secret file.

| Backend | Environment variable | Secret-file variable |
| --- | --- | --- |
| `anthropic` | `ANTHROPIC_API_KEY` | `ANTHROPIC_API_KEY_FILE` |
| `openai` | `OPENAI_API_KEY` | `OPENAI_API_KEY_FILE` |
| `leanstral` | `LEANSTRAL_API_KEY` | `LEANSTRAL_API_KEY_FILE` |
| `openai-compat`, `leanstral-local` | `SCRIBE_API_KEY` (optional) | `SCRIBE_API_KEY_FILE` (optional) |

A secret file contains one token with an optional trailing newline. Mount it
read-only and grant access only to the account that needs it. An explicit
non-empty legacy `--api-key` takes precedence, followed by a non-empty provider
environment variable and then its `*_FILE`. Prefer the file or environment to
avoid exposing the key in shell history or process arguments. The `claude`
backend uses Claude Code's credentials and has its own configuration. The
isolated protocol-pilot script currently takes `OPENAI_API_KEY` from its own
environment in live mode.

Scribe does not discover or execute `.env` files. For local Docker development,
copy [the blank template](.env.example) with private permissions, fill in just
the selected provider, then run Docker with `--env-file .env`.

```sh
umask 077
cp -n .env.example .env
chmod 600 .env
```

Keep the file out of source control, shared folders, image builds, and CI
artifacts. Container environment variables can be inspected by Docker
administrators. For a managed deployment, use a read-only secret file or an
approved secret-injection mechanism. Configure HTTPS and trusted gateway URLs
for remote model requests.

This command mounts an Anthropic key file and passes its path to Scribe.
Grant the image's `scribe` account (UID 10001) read access to the file.

```sh
docker run --rm \
  --mount "type=bind,src=$SCRIBE_SECRET_PATH,dst=/run/secrets/anthropic,readonly" \
  -e ANTHROPIC_API_KEY_FILE=/run/secrets/anthropic \
  ghcr.io/lucidsamuel/scribe:latest scribe demo --live --backend anthropic
```

## Running Scribe

`judge`, `refute`, `proof-pilot`, and local verification execute Lean on the host.
Lean elaboration can execute code. Use trusted Lake projects and proof
artifacts and run model-generated proofs in a disposable environment with no
host credentials, sensitive mounts, or unrestricted network access. Keep the
model request in a separate process when checking untrusted results. The
[protocol pilot](benchmark/protocol-pilot/README.md) has a separate Docker-based
candidate worker and verifier.

`scribe evidence verify` reads a data manifest and recalculates results using
built-in operations. Keep the directory immutable during verification.
Obtain the manifest from a trusted source before relying on its digests.
Anyone who changes both a measurement and the manifest can supply a matching
digest. Review the assumptions and the meaning of each comparison separately.

Adding `--claim` requests a fresh Lean replay, as does `scribe claim coverage`.
Use only a trusted claim package, artifact root and Lake project. Lake may
write build artifacts. A receipt saved with `--receipt-out` can include local
paths and build logs. Keep it private.

For [authenticated captures](docs/execution-provenance.md), pin the public key
and plan independently and retain the original reviewer challenge. Always
supply those inputs and choose a verification mode when authentication is
required. The unsigned workflow remains available for older packages.
Keep private keys and the reviewer ledger outside the repository. Trust the
collector environment and use a private persistent local filesystem. A copied
or restored ledger can admit a replay. A signature does not attest a device,
clock, process isolation or complete logging.

The [reservation experiment](docs/reservation-traces.md) separates
verification of a data package from candidate capture. Capture explicitly
executes four Python modules from the one pinned public simulation archive.
Use a trusted copy. Isolated Python imports do not sandbox code. Only
synthetic public vectors belong in this fixture. Treat recorder identity,
logging completeness and the runtime environment as separate assumptions.

`scribe cargo calibrate` and `scribe foundry calibrate` execute Cargo and Forge
on the host. Run them only with trusted projects and manifests. Staging excludes
environment, key, and credential files, and both runners clear the inherited
environment and forward only a minimal set of toolchain variables. A temporary
working directory does not sandbox build scripts, proc macros, or test code.

Scope cache directories to a trusted workspace and operator. For external
evidence, independently rebuild and recheck it in an isolated environment
using trusted toolchain and dependency inputs. A claim receipt records the
verification run and its scope.

Live model requests send proof context and diagnostics to the selected
provider. Treat those inputs, the provider response, journals, transcripts, and
claim receipts as potentially confidential. Use a private output directory
such as `.local/` and review artifacts before sharing them.

## Reporting a vulnerability

Contact the maintainer privately before opening a public issue with security
details. Use [GitHub's private vulnerability report form](https://github.com/LucidSamuel/scribe/security/advisories/new)
if it is enabled, or use the maintainer's [GitHub profile](https://github.com/LucidSamuel)
to find a private contact channel. Include the affected revision, the relevant
trust boundary, and the expected behavior. Remove credentials and private
inputs from any attachments.
