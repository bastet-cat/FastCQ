# ADR 0002: Use Turso Database, not libSQL

## Status

Accepted for the product database engine.

## Decision

Use the official Rust `turso` crate and Turso Database engine for local
repository databases. Do not use the `libsql` crate as a substitute. Keep the
FastCQ schema and code on the public embedded API; do not fork the engine.

FastCQ currently pins `turso = 0.9.0-pre.6`. This is a pre-1.0 release and must
be treated as an actively evolving dependency, with independent backups and
engine-specific compatibility checks before production use.

## Compatibility choices

- Use ordinary rowid tables. `WITHOUT ROWID` is experimental and has important
  limitations in the current Turso compatibility matrix.
- Do not invoke in-place `VACUUM`; it is experimental. `compact` prunes
  unreferenced rows but does not promise physical page reclamation.
- Use Turso's default local journal mode rather than forcing a SQLite PRAGMA.
- Treat a local database file as single-process-owned.
- Use the `fastcq-turso-v1` metadata marker. Existing libSQL databases are
  rejected and must be reindexed to a new file; no cross-engine migration is
  implemented.

## Consequences

The earlier Maat measurements are libSQL baseline data, not Turso results.
The Turso measurement uses the official Turso engine. Its schema and storage behavior cannot
be compared to the prior result as an engine-only benchmark: the Turso schema
uses rowid tables and does not run the prior libSQL `VACUUM` compaction.

References: [Turso Rust quickstart](https://docs.turso.tech/sdk/rust/quickstart),
[Turso compatibility matrix](https://github.com/tursodatabase/turso/blob/main/COMPAT.md),
[Turso project status](https://github.com/tursodatabase/turso#faq).
