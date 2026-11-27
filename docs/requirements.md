# FastCQ requirements and validation register

This register derives requirements from the original SCDB architecture brief and
the decisions made in this conversation. “Present” describes repository code.
“Validated” requires an executed check with recorded evidence. A requirement can
be present without being validated.

## Functional requirements

| ID | Requirement | Priority | Current status | Validation evidence required |
| --- | --- | --- | --- | --- |
| F-01 | Maintain one portable local database per repository | P0 | Partial: local Turso Database file; `fastcq-turso-v1` refuses prior libSQL/unknown formats; migration/backup is absent | Open, close, copy, reopen, and verify an isolated fixture database |
| F-02 | Parse supported source files with versioned language adapters | P0 | Partial: fixed Rust, Go, TypeScript/TSX, JavaScript/JSX grammars | Adapter fixtures, syntax errors, grammar identity, unsupported-file reporting |
| F-03 | Normalize ASTs deterministically under Structural, Semantic-oriented, and Lossless profiles | P0 | Partial: deterministic structural encoding only; comments/formatting are dropped | Golden encodings per profile; lossless byte-for-byte reconstruction |
| F-04 | Ingest the full reachable Git commit DAG, refs, tags, and multiple parents | P0 | Partial: traverses current reachable refs and stores all commit parents; unreachable/pruned reachability is not tracked | Compare all fixture OIDs, ref targets, parent order, and unreachable commits |
| F-05 | Reuse unchanged blobs and process each distinct source blob once per format/profile | P0 | Partial: persistent cache keyed by Git blob and language; only supported grammars/profiles exist | Ingestion counters and parser invocation counts over repeated blobs |
| F-06 | Resume ingestion after interruption and reconcile ref changes/force-push | P0 | Partial: per-commit transactions and idempotent skip; stale unreachable commit data is retained | Kill/restart at checkpoints; add, move, and delete refs; compare final graph |
| F-07 | Persist each commit’s complete file state and reconstruct any indexed revision | P0 | Partial: file changes against first parent and lazy single-file reconstruction; no whole-tree reconstruction/root verification | Reconstruct all fixture commits and compare each supported file and tree state |
| F-08 | Persist structural objects immutably with canonical, portable hashes | P0 | Partial: whole-file BLAKE3 over format/language and encoded tree; no normalization profile identity | Cross-process golden hashes and schema/grammar/profile domain separation |
| F-09 | Deduplicate at adaptive file/declaration/subtree granularity | P1 | Partial: whole-file structures only | Repeated subtree corpus and net physical bytes including reference/index overhead |
| F-10 | Produce deterministic structural diffs and reconstruct the target state | P1 | Missing | Apply insert/delete/update/move/reorder operations and verify target hash |
| F-11 | Support merge state and diff against each parent | P1 | Partial: all parents are stored; state changes are relative to first parent and queries follow that chain only | Merge fixtures with divergent parents and per-parent reconstruction checks |
| F-12 | Provide AST, subtree, commit, file-history, diff, and structural-search queries | P1 | Partial: current and historical single-file AST, stats, refresh | Query fixtures with expected outputs, limits, and provenance |
| F-13 | Provide syntactic symbols, occurrences, references, and impact traversal | P1 | Partial: compact current working-tree identifier occurrence index, name queries, and bounded file-level syntactic impact via MCP; no historical symbol queries or semantic resolution | Scope/collision/reference fixtures; cyclic graph traversal, deterministic results, watcher update/delete, migration from the initial occurrence schema, and explicit non-semantic provenance |
| F-14 | Support optional semantic analysis and vector indexes as rebuildable derived data | P2 | Missing | Rebuild/delete derived indexes without changing structural roots; version invalidation |
| F-15 | Keep the live working tree current during an MCP session | P0 | Partial: supported-file watcher, coalescing, startup race closure, and error-triggered reconciliation; event-loss stress tests remain | Create/edit/delete/rename, atomic-save, event burst, overflow and restart-rescan tests |
| F-16 | Expose bounded, provenance-rich MCP tools for agent workflows | P1 | Partial: AST, stats, refresh, verify, compact, syntactic symbol/reference, and impact tools; syntactic-only provenance and result caps | MCP protocol client tests, result limits, commit/path provenance, error behavior |
| F-17 | Provide CLI and Rust SDK entry points for ingestion, querying, verification, stats, and compaction | P1 | Partial: binary supports `--ingest-only`; no full CLI or SDK contract | Command/API integration checks on a fixture repository |
| F-18 | Report ingest throughput, physical storage, dedup/compression, and query latency | P0 | Partial: cold bytes/s and live physical DB/sidecars reported; Git size and query latency measured in report, not emitted as durable benchmark histograms | Reproducible cold/incremental benchmarks with full sidecar accounting |
| F-19 | Offer equivalent SQLite baseline and compare it with embedded Turso Database | P1 | Missing | Same corpus/workload results and physical-size measurements on both backends |
| F-20 | Compact storage, reclaim unreachable objects, and choose checkpoints adaptively | P2 | Partial: MCP compaction prunes unreferenced dictionaries/structures; physical page reclamation and adaptive checkpoints are not implemented | Before/after size, integrity, and historical reconstruction checks |
| F-21 | Synchronize structural history with a remote paired to a Git remote using push/pull workflows | P2 | Direction accepted, not implemented; transfer must use immutable structural objects and metadata, never copy the local Turso file/WAL | Push/pull linear, branched, and merge histories; clean restore; zero-object repeat sync; interruption/resume; hash verification; ref consistency and conflict tests |
| F-22 | Provide a Git integration that coordinates Git refs and structural remote refs | P2 | Mechanism open (remote helper, client plugin, or explicit paired commands); no plugin or server exists | End-to-end paired push/pull; Git success plus structural failure must surface durable `pending` and retry without false success |

## Non-functional requirements

| ID | Requirement | Priority | Current status | Validation evidence required |
| --- | --- | --- | --- | --- |
| N-01 | Preserve correctness and database integrity across partial failures | P0 | Partial: file updates, initial schema/format marker, and occurrence migration are transactional; no injected crash recovery suite | Inject failures around writes; reopen and run `verify` |
| N-02 | Use deterministic serialization and hash domains containing format, grammar, language, and profile identity | P0 | Partial: format/grammar/language encoded; profile identity is not implemented | Golden vectors and intentional version-change invalidation tests |
| N-03 | Preserve commit-DAG ancestry and immutable historical state | P0 | Partial: commits/ordered parents and immutable file-state changes are stored; only first-parent file reconstruction exists | Reconstruct all fixture revisions after later updates and compaction |
| N-04 | Minimize bytes, write amplification, and redundant indexes based on measurement | P0 | Measured for one repository; smaller than all of `.git`, but about 4.8x the temporary Git pack containing only indexed source blobs. The core like-for-like storage goal is not met | Physical database/WAL/pack accounting against equivalent Git history |
| N-05 | Bound CPU, memory, file size, AST depth, and decompression output for untrusted repositories | P0 | Partial: 8 MiB source limit, 2,048 AST depth cap, 64 MiB output cap, and 64 MiB Zstandard window cap; parser CPU and concurrency budgets remain | Oversized, deeply nested, corrupt, and decompression-bomb fixtures |
| N-06 | Do not execute repository code or hooks and do not follow unsafe symlinks | P0 | Partial symlink checks; Git path handling absent | Hostile repo fixtures and process/network audit |
| N-07 | Keep repository data isolated and runtime operation local without cloud services | P0 | Partial local DB | Offline build/run and cross-repository isolation checks |
| N-08 | Apply backpressure and recover from dropped or duplicated filesystem events | P0 | Partial: path events are coalesced and watcher errors trigger full reconciliation; no stress-tested OS overflow recovery | Event-flood test followed by full reconciliation and state comparison |
| N-09 | Keep parsing/storage abstractions independent and support Turso plus SQLite backends | P1 | Missing abstraction | Backend conformance suite |
| N-10 | Make schema and binary formats versioned and migratable | P1 | Partial: v2 metadata marker rejects nonempty unversioned DBs; automated migration is absent | Upgrade fixtures from every supported prior schema/format |
| N-11 | Avoid logging source code, secrets, and sensitive literals | P0 | Partial: paths/hashes only | Capture logs under parse, storage, and MCP failures |
| N-12 | Keep resource use configurable and concurrency bounded | P1 | Partial: source size and parser depth guards; watcher path coalescing has no configured cap | Stress benchmarks measuring peak memory, CPU, and queue behavior |
| N-13 | Provide reproducible benchmarks with corpus and environment metadata | P0 | Partial: one repository report records environment and commands; no machine-readable repeatable suite | Re-run benchmark command and compare machine-readable reports |
| N-14 | Ensure query results identify source revision and distinguish syntax from semantic resolution | P1 | Partial: historical AST result includes commit-selected path but current AST has no revision metadata; semantic resolution is absent | Contract tests for provenance and unresolved symbol candidates |
| N-15 | Make remote object sync deterministic, resumable, authenticated, and safe under concurrent ref updates | P2 | Direction accepted, protocol not implemented; format manifest, object validation, pending sync states, leases, authorization, retention, and GC remain to be specified | Fault injection at every transfer phase; concurrent writer/ref lease tests; corrupt/oversized/incompatible object rejection; retry and GC reachability tests |

## Implementation order and gates

1. **P0 foundation — partial:** Turso format marker, source limits, local Turso Database,
   watcher coalescing and error reconciliation exist. Remaining gate: profiles,
   schema migrations, bounded decoder/decompression, and storage abstraction.
2. **P0 historical core — prototype implemented:** reachable commits, refs, ordered
   parents, cached source parses, first-parent file deltas, and lazy single-file
   reconstruction are implemented and tested with branch/merge/delete fixtures.
   Remaining gate: ref pruning, complete tree reconstruction, root verification,
   per-parent merge state, and interruption/fault injection.
3. **P0 evidence — one corpus measured:** cold ingestion, physical database and
   sidecars, Git full-repository and source-object comparisons, live update, and
   single-file query timings are recorded in `reports/maat-history.md`. The fair
   source-object comparison shows the storage objective is not met. Remaining gate:
   repeatable benchmark suite, phase timing, and CLI-exported histograms.
4. **P1 structural queries — partial:** syntactic working-tree occurrence lookup,
   reference search, and bounded file impact traversal are implemented through
   MCP. Remaining: historical symbol index, structural diffs, subtree queries,
   changed-symbol queries, richer result provenance, CLI and SDK. Gate: MCP
   protocol integration tests, semantic fixtures, and broad latency benchmarks.
5. **P1/P2 storage evolution:** SQLite comparison, packfiles, adaptive delta and
   checkpoints, GC, optional semantic/vector data. Gate: backend conformance,
   corruption/failure recovery, and measured net storage benefit.
6. **P2 remote replication:** implement a content-addressed structural object
   protocol and Git push/pull integration as specified in
   `architecture/adr/0003-remote-structural-sync.md`. Keep local Turso/WAL out of
   the wire format. Gate: resumable integrity-checked transfer, explicit
   cross-server partial-failure state, ref conflict handling, and reproducible
   transfer/storage benchmarks.

## Validation commands

```sh
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
cargo test --release --all-targets
cargo run --release --bin fastcq-mcp -- --root fixtures/repository
```

Passing these commands validates only implemented requirements. The full
acceptance gate also requires the fixture, backend, failure-injection, MCP, and
benchmark checks identified in the tables above.
