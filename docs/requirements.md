# FastCQ requirements and validation register

This register derives requirements from the architecture brief and product
decisions. “Present” describes repository code; “validated” requires an executed
check with recorded evidence. The status statements in the original baseline
below predate the current wave implementation. Use the dated, task-by-task
[implementation validation report](../reports/implementation-validation.md)
as the current status source. The functional and non-functional requirements
remain the acceptance scope; a green workspace suite does not close a partial
acceptance check.

## Functional requirements

| ID | Requirement | Priority | Current status | Validation evidence required |
| --- | --- | --- | --- | --- |
| REQ-F-01 | Maintain one portable local database per repository | P0 | Partial: local Turso Database file; `fastcq-turso-v1` refuses prior libSQL/unknown formats; migration/backup is absent | Open, close, copy, reopen, and verify an isolated fixture database |
| REQ-F-02 | Parse supported source files with versioned language adapters | P0 | Partial: Rust, Go, Python, Java, C#, C, C++, TypeScript/TSX, JavaScript/JSX, and SQL adapters; SQL base/PostgreSQL/SQLite grammars | Adapter fixtures, syntax errors, grammar identity, unsupported-file reporting |
| REQ-F-03 | Normalize ASTs deterministically under Structural, Semantic-oriented, and Lossless profiles | P0 | Partial: deterministic structural encoding only; comments/formatting are dropped | Golden encodings per profile; lossless byte-for-byte reconstruction |
| REQ-F-04 | Ingest the full reachable Git commit DAG, refs, tags, and multiple parents | P0 | Partial: traverses current reachable refs and stores all commit parents; unreachable/pruned reachability is not tracked | Compare all fixture OIDs, ref targets, parent order, and unreachable commits |
| REQ-F-05 | Reuse unchanged blobs and process each distinct source blob once per format/profile | P0 | Partial: persistent cache keyed by Git blob and language; only supported grammars/profiles exist | Ingestion counters and parser invocation counts over repeated blobs |
| REQ-F-06 | Resume ingestion after interruption and reconcile ref changes/force-push | P0 | Partial: per-commit transactions and idempotent skip; stale unreachable commit data is retained | Kill/restart at checkpoints; add, move, and delete refs; compare final graph |
| REQ-F-07 | Persist each commit’s complete file state and reconstruct any indexed revision | P0 | Partial: file changes against first parent and lazy single-file reconstruction; no whole-tree reconstruction/root verification | Reconstruct all fixture commits and compare each supported file and tree state |
| REQ-F-08 | Persist structural objects immutably with canonical, portable hashes | P0 | Partial: whole-file BLAKE3 over format/language and encoded tree; no normalization profile identity | Cross-process golden hashes and schema/grammar/profile domain separation |
| REQ-F-09 | Deduplicate at adaptive file/declaration/subtree granularity | P1 | Partial: whole-file structures only | Repeated subtree corpus and net physical bytes including reference/index overhead |
| REQ-F-10 | Produce deterministic structural diffs and reconstruct the target state | P1 | Partial: domain operations and on-demand historical diff API verify the target hash; deltas are not persisted | Apply insert/delete/update/move/reorder operations and verify target hash, including merge parents |
| REQ-F-11 | Support merge state and diff against each parent | P1 | Partial: all parents are stored; state changes are relative to first parent and queries follow that chain only | Merge fixtures with divergent parents and per-parent reconstruction checks |
| REQ-F-12 | Provide AST, subtree, commit, file-history, diff, and structural-search queries | P1 | Partial: current/historical file AST, generation-scoped current subtrees by preorder ordinal, exact current identifier search, bounded exact node-type structural search, declaration-level current symbol context, first-parent file history, per-commit file changes, on-demand per-file historical diff, and exact-name symbol history (tracked under REQ-F-13) are available; cross-revision structural filters and subtree comparison are absent | Query fixtures with expected outputs, limits, and provenance |
| REQ-F-13 | Provide syntactic symbols, occurrences, references, and impact traversal | P1 | Partial: exact identifier search scans current ASTs; Rust definitions, call candidates, and identifier references are persisted as deduplicated source-versioned projections for worktree generations and reachable commits. Rust current-reference, exact-name symbol history, and directed call-flow queries are available with coverage/provenance metadata. Impact remains current-only and reparses calls on demand; compiler resolution, rename continuity, and multi-language reference extraction are absent | Cosmetic-edit offset regression across current and historical revisions; scope/collision fixtures; cyclic graph traversal, deterministic results, watcher update/delete, legacy projection migration, and explicit non-semantic provenance |
| REQ-F-14 | Support semantic code retrieval through versioned embeddings linked to symbols and AST locations | P1 | Embedding profile/chunk/vector/provenance contracts and Turso persistence with exact cosine retrieval exist; Rust APIs accept caller-supplied query vectors. No built-in provider, chunk/index publication workflow, ANN, or automatic current HEAD projection exists | Retrieval fixtures for natural-language intent, cross-language/cross-word matches, exact source provenance, stale-version invalidation, and repeatable model-free structural operation |
| REQ-F-23 | Support embedding providers and vector-index backends as optional, replaceable components | P2 | Provider-independent types and validation are implemented; no provider or Turso vector-index adapter is implemented | Provider contract tests, deterministic model/chunk identities, dimension validation, backend conformance, and rebuild without changing structural roots |
| REQ-F-15 | Keep the live working tree current through the library file listener | P0 | Partial: supported-file watcher, coalescing, startup race closure, and error-triggered reconciliation; event-loss stress tests remain | Create/edit/delete/rename, atomic-save, event burst, overflow and restart-rescan tests |
| REQ-F-16 | Expose bounded, provenance-rich Rust APIs for codebase workflows | P1 | Partial: library APIs cover repository info, reindex, verification, bounded current/historical AST and evidence, subtrees, symbol context, identifier and node-type searches, semantic lookup over caller-supplied vectors, persisted Rust references, symbol history, current Rust syntactic impact and call-flow, per-commit file changes, file history, and bounded historical structural diff. Flow reports unresolved syntactic call candidates and bounds aggregate projection loading. Response-size limits are byte-based; exact model-tokenizer accounting belongs to the consumer. Automatic embedding generation/backfill orchestration and structural compaction remain absent | Rust API tests for query limits, revision/path provenance, partial coverage, errors, and watcher updates |
| REQ-F-18 | Report ingest throughput, physical storage, dedup/compression, and query latency | P0 | Partial: current/history throughput and physical bytes with sidecars, Git reference, and warmed AST query latency are recorded for the Maat corpus; CPU and the complete cold/incremental/query matrix remain unmeasured | Reproducible cold/incremental benchmarks with full sidecar accounting |
| REQ-F-19 | Offer equivalent SQLite baseline and compare it with embedded Turso Database | P1 | Partial: synthetic same-payload BLOB comparison exists; no production schema/backend conformance run | Same corpus/workload and physical-size measurements on both backends |
| REQ-F-20 | Compact storage, reclaim unreachable objects, and choose checkpoints adaptively | P2 | Not implemented: no physical reclamation, historical object GC, or adaptive checkpoints | Before/after size, integrity, and historical reconstruction checks |
| REQ-F-21 | Synchronize structural history with a remote paired to a Git remote using push/pull workflows | P2 | Direction accepted, not implemented; transfer must use immutable structural objects and metadata, never copy the local Turso file/WAL | Push/pull linear, branched, and merge histories; clean restore; zero-object repeat sync; interruption/resume; hash verification; ref consistency and conflict tests |
| REQ-F-22 | Provide a Git integration that coordinates Git refs and structural remote refs | P2 | Mechanism open (remote helper, client plugin, or explicit paired commands); no plugin or server exists | End-to-end paired push/pull; Git success plus structural failure must surface durable `pending` and retry without false success |

## Non-functional requirements

| ID | Requirement | Priority | Current status | Validation evidence required |
| --- | --- | --- | --- | --- |
| REQ-N-01 | Preserve correctness and database integrity across partial failures | P0 | Partial: file updates, initial schema/format marker, and occurrence migration are transactional; no injected crash recovery suite | Inject failures around writes; reopen and run `verify` |
| REQ-N-02 | Use deterministic serialization and hash domains containing format, grammar, language, and profile identity | P0 | Partial: format/grammar/language/profile are included in canonical identity; profile persistence and round-trip workflows are incomplete | Golden vectors and intentional version-change invalidation tests |
| REQ-N-03 | Preserve commit-DAG ancestry and immutable historical state | P0 | Partial: commits/ordered parents and immutable file-state changes are stored; only first-parent file reconstruction exists | Reconstruct all fixture revisions after later updates and compaction |
| REQ-N-04 | Minimize bytes, write amplification, and redundant indexes based on measurement | P0 | Measured for one repository; smaller than all of `.git`, but about 4.8x the temporary Git pack containing only indexed source blobs. The core like-for-like storage goal is not met | Physical database/WAL/pack accounting against equivalent Git history |
| REQ-N-05 | Bound CPU, memory, file size, AST depth, and decompression output for untrusted repositories | P0 | Partial: 8 MiB source limit, 512 AST depth cap, 64 MiB output cap, and 64 MiB Zstandard window cap; parser CPU and concurrency budgets remain | Oversized, deeply nested, corrupt, and decompression-bomb fixtures |
| REQ-N-06 | Do not execute repository code or hooks and do not follow unsafe symlinks | P0 | Partial symlink checks; Git path handling absent | Hostile repo fixtures and process/network audit |
| REQ-N-07 | Keep repository data isolated and runtime operation local without cloud services | P0 | Partial local DB | Offline build/run and cross-repository isolation checks |
| REQ-N-08 | Apply backpressure and recover from dropped or duplicated filesystem events | P0 | Partial: path events are coalesced and watcher errors trigger full reconciliation; no stress-tested OS overflow recovery | Event-flood test followed by full reconciliation and state comparison |
| REQ-N-09 | Keep parsing/storage abstractions independent and support Turso plus SQLite backends | P1 | Missing abstraction | Backend conformance suite |
| REQ-N-10 | Make schema and binary formats versioned and migratable | P1 | Partial: v2 metadata marker rejects nonempty unversioned DBs; automated migration is absent | Upgrade fixtures from every supported prior schema/format |
| REQ-N-11 | Avoid logging source code, secrets, and sensitive literals | P0 | Partial: paths/hashes only | Capture logs under parse and storage failures |
| REQ-N-12 | Keep resource use configurable and concurrency bounded | P1 | Partial: source size and parser depth guards; watcher path coalescing has no configured cap | Stress benchmarks measuring peak memory, CPU, and queue behavior |
| REQ-N-13 | Provide reproducible benchmarks with corpus and environment metadata | P0 | Partial: one repository report records environment and commands; no machine-readable repeatable suite | Re-run benchmark command and compare machine-readable reports |
| REQ-N-14 | Ensure query results identify source revision and distinguish syntax from semantic resolution | P1 | Partial: historical AST result includes commit-selected path but current AST has no revision metadata; semantic resolution is absent | Contract tests for provenance and unresolved symbol candidates |
| REQ-N-15 | Make remote object sync deterministic, resumable, authenticated, and safe under concurrent ref updates | P2 | Direction accepted, protocol not implemented; format manifest, object validation, pending sync states, leases, authorization, retention, and GC remain to be specified | Fault injection at every transfer phase; concurrent writer/ref lease tests; corrupt/oversized/incompatible object rejection; retry and GC reachability tests |
| REQ-N-16 | Keep semantic retrieval reproducible and traceable to model configuration and exact source revision | P1 | Caller-supplied vectors can be searched by exact profile and revision; result coverage, source placements, query/vector bounds, and candidate truncation are explicit. Model execution, automated chunk publication, and input-template identity remain absent | Golden identity hashes; model/dimension mismatch rejection; commit/path/AST selector provenance; stale chunk isolation |

## Implementation order and gates

1. **P0 foundation — partial:** Turso format marker, source limits, local Turso Database,
   watcher coalescing and error reconciliation exist. Remaining gate: profiles,
   schema migrations, bounded decoder/decompression, and storage abstraction.
2. **P0 historical core — initial implementation:** reachable commits, refs, ordered
   parents, cached source parses, first-parent file deltas, and lazy single-file
   reconstruction are implemented and tested with branch/merge/delete fixtures.
   Remaining gate: ref pruning, complete tree reconstruction, root verification,
   per-parent merge state, and interruption/fault injection.
3. **P0 evidence — one corpus measured:** cold ingestion, physical database and
   sidecars, Git full-repository and source-object comparisons, live update, and
   single-file query timings are recorded in `reports/maat-history.md`. The fair
   source-object comparison shows the storage objective is not met. Remaining gate:
   repeatable benchmark suite and phase timing.
4. **P1 structural queries — partial:** bounded current and historical AST queries,
   exact current identifier search, and on-demand historical structural diff are available. The diff is not persisted.
   Current Rust-only syntax impact is exposed through the library API after source-set
   freshness checks, with aggregate output limits; it reparses source on demand.
   Persisted Rust reference projections and bounded current-reference/symbol-history
   queries are implemented; coverage is explicit. Remaining: historical impact,
   compiler resolution, multi-language relations, exact model-token accounting,
   and broader Rust API coverage.
5. **P1/P2 storage evolution:** SQLite comparison, packfiles, adaptive delta and
   checkpoints, GC, optional semantic/vector data. Gate: backend conformance,
   corruption/failure recovery, and measured net storage benefit.
6. **P2 remote replication:** implement a content-addressed structural object
   protocol and Git push/pull integration as specified in the product scope.
   Keep local Turso/WAL out of the wire format. Gate: resumable
   integrity-checked transfer, explicit
   cross-server partial-failure state, ref conflict handling, and reproducible
   transfer/storage benchmarks.
7. **P1 semantic retrieval foundation:** add provider and derived-index adapters
   around the contracts in `src/semantic_domain` and `src/semantic_storage`; validate Turso vector support at the
   pinned release before choosing its vector index. Gate: semantic result
   relevance, exact commit/symbol provenance, embedding identity invalidation,
   and measured storage/latency on the Maat corpus.

## Validation commands

```sh
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
cargo test --release --all-targets
```

Passing these commands validates only implemented requirements. The full
acceptance gate also requires fixture, backend, failure-injection, file-listener,
and benchmark checks identified in the tables above.
