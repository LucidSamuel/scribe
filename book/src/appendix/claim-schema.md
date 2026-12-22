# Claim Package Schema

This appendix lists the fields of a version 1 claim package and the rules that
sealing enforces on each. Every object rejects unknown fields, so a misspelled
key is an error and is never ignored. [Claim Packages](../guide/claims.md)
explains how the fields are used.

## Top-Level Fields

| Field | Type | Rule |
|---|---|---|
| `schema_version` | integer | Must be `1`. |
| `claim_id` | string | Non-empty. |
| `source_revision` | string | A full Git object ID: 40 or 64 hexadecimal characters. |
| `toolchain` | string | Non-empty. `claim verify` requires it to equal the project's `lean-toolchain` file. |
| `parameters` | map of string to string | May be empty. Keys and values must be non-empty. |
| `artifacts` | map of ID to artifact | Every artifact is rehashed. |
| `propositions` | list | At least one. Declaration names must be unique. |
| `heuristics` | list | May be empty. IDs must be unique. |
| `cost_ledger` | list | May be empty. IDs must be unique. |

## Artifact

| Field | Rule |
|---|---|
| `path` | Relative to the package root. Absolute paths, `..` components, and symbolic links that resolve outside the root are rejected. |
| `sha256` | Lowercase hexadecimal SHA-256 of the file's bytes. |

## Proposition

| Field | Rule |
|---|---|
| `declaration` | The fully qualified name of a Lean theorem. |
| `statement` | A Lean term for the proposition the theorem is expected to prove. |
| `artifact_id` | The ID of the artifact that defines the theorem. |
| `trust` | One of `kernel`, `native_decide`, and `unchecked`. This is a declaration by the author. `claim verify` rejects `native_decide`. |
| `axioms` | The axioms the theorem depends on. `claim verify` requires an exact match and allows only `propext`, `Classical.choice`, and `Quot.sound`. |

## Heuristic

| Field | Rule |
|---|---|
| `id` | Non-empty and unique. |
| `scope` | Non-empty. What the assumption covers. |
| `evidence` | At least one artifact ID. |
| `limitations` | Non-empty. Where the assumption is known to be weak. |

## Cost Entry

| Field | Rule |
|---|---|
| `id` | Non-empty and unique. |
| `quantity` | An unsigned integer or a fraction with a nonzero denominator, as a string: `"42"` or `"3/2"`. |
| `unit` | Non-empty. |
| `scope` | Non-empty. |
| `evidence` | At least one artifact ID. |
| `extrapolation` | Optional. The rule used when the quantity was extrapolated and not measured. |

Quantities are strings so that an exact value survives serialization. A
floating-point number would be rounded.

## The Seal

A sealed package is the package together with `package_sha256`, the SHA-256 of
the package serialized as compact JSON with map keys in sorted order. The digest
identifies a package within this schema version. It is not a signature, and it
is not a general-purpose JSON normalization.

## A Package with Every Section

```json
{
  "schema_version": 1,
  "claim_id": "example-parameter-bound",
  "source_revision": "0123456789abcdef0123456789abcdef01234567",
  "toolchain": "leanprover/lean4:v4.30.0-rc2",
  "parameters": {
    "chains": "53",
    "max_step": "7"
  },
  "artifacts": {
    "bounds": {
      "path": "src/Bounds.lean",
      "sha256": "<filled in by scribe claim sync>"
    },
    "notes": {
      "path": "docs/model-notes.md",
      "sha256": "<filled in by scribe claim sync>"
    }
  },
  "propositions": [
    {
      "declaration": "Bounds.max_digit_sum",
      "statement": "53 * 7 = 371",
      "artifact_id": "bounds",
      "trust": "kernel",
      "axioms": []
    }
  ],
  "heuristics": [
    {
      "id": "hash-as-random-function",
      "scope": "The chain hash is modeled as a random function.",
      "evidence": ["notes"],
      "limitations": "No proof is given for the concrete hash function."
    }
  ],
  "cost_ledger": [
    {
      "id": "hash-calls-per-signature",
      "quantity": "371",
      "unit": "hash calls",
      "scope": "Upper bound for one signature at these parameters.",
      "evidence": ["bounds"],
      "extrapolation": null
    }
  ]
}
```
