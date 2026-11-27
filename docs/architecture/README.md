# FastCQ PoC

## Primary PoC objective

Map the complete reachable Git commit DAG for a repository, from its initial
commit through the selected refs, parsing each newly encountered source blob once
and recording each commit's file state. Changes should reuse unchanged blobs and
structural values. The MCP listener then maintains the current, potentially
uncommitted working-tree state during an agent session. Its filesystem events are
invalidation signals: after a short debounce it reads the current file state.

The implementation now ingests commits reachable from Git refs, stores commit
parents and refs, caches parsed source blobs, and records file changes relative to
the first parent. Historical file queries follow that ancestry lazily. This is a
file-level delta prototype; it does not yet reconstruct or verify an entire
commit tree.

## Remote structural copy and Git workflow

The selected direction is a structural remote paired with a Git remote, so users
can synchronize structural history through a familiar push/pull workflow. Local
Turso remains the working database. The remote receives missing immutable,
content-addressed structural objects plus commit ancestry, structural roots,
format manifests, and mutable refs. Push/pull negotiates missing objects against
advertised refs; objects can be batched in transfer packs similar to Git
packfiles. It does **not** transfer a copy of the local Turso file or its WAL.
Pull restores/verifies structural objects into the local database; it does not
require a remote database file. The remote service may use its own WAL or
transaction log internally, invisible to the Git client/plugin.

The Git integration is not implemented yet. The exact Git hook, remote-helper,
or client-plugin mechanism remains open. Because the Git server and structural
server are separate systems, paired pushes cannot be assumed to be atomic. The
planned protocol uploads and verifies immutable objects first, publishes
structural refs only after the corresponding Git refs are accepted, and
persists an idempotent `pending` state if one side succeeds and the other fails.
It must also define ref leases/conflict handling, authentication, resumption,
format compatibility, retention, and garbage collection. See
[`adr/0003-remote-structural-sync.md`](adr/0003-remote-structural-sync.md).

This remote is a replication/recovery direction, not part of the local PoC
acceptance gate. The local index remains usable and rebuildable without a remote
service. The ADR lists the correctness and transfer benchmarks required before
production use.

## Measurements and definitions

- **Mapped bytes/second:** total uncompressed source bytes from distinct,
  reachable Git blobs actually parsed, divided by wall-clock time for the full
  cold ingestion. The current report has an end-to-end figure, not per-phase
  timings.
- **Mapping duration:** wall time from starting ingestion to durable completion,
  including commit/tree traversal and database writes. Also report commits,
  distinct source blobs, and files processed per second.
- **FastCQ physical bytes:** closed/checkpointed database size plus every persistent
  sidecar or pack required to reopen it. Report peak pre-checkpoint size separately.
- **Git physical bytes:** after packing/GC on a disposable clone, measure the
  object database and report whole `.git` size separately. Use identical refs and
  reachable history for both systems.
- **Relative storage:** `FastCQ physical bytes / Git physical bytes * 100`. Report
  both whole `.git` and Git objects for indexed source blobs. This is a size
  comparison, not a lossless-equivalence claim: the current structural encoding
  discards comments/formatting and supports Rust, Go, TypeScript, and JavaScript.
  The source-object comparison is the fairer storage baseline; the full `.git`
  comparison includes non-source repository data omitted by FastCQ.
- **Cold vs incremental:** measure a clean full-history ingestion, then separately
  measure ingestion after adding commits and after live working-tree edits.

Use a fixed corpus and record repository identity, refs, commit count, distinct
blob count, source-language coverage, ignored paths, Git version, FastCQ format and
grammar versions, hardware, and command lines. Do not compare a working-tree-only
index against a full-history Git repository.

## Agent-query benchmark suite

Measure query latency independently from ingestion. For each operation, report
warm-cache and cold-process results, p50/p95/p99, result count, bytes read from
the database, and peak memory. Separate database/index time from end-to-end time
including AST decoding and response formatting. Use identical commit, scope, and
result limits for all implementations.

| Workload | Best case | Worst case | Correctness check |
| --- | --- | --- | --- |
| Symbol lookup | Exact, indexed symbol in a small scope | Common/ambiguous name across the full repository and historical range | Return every expected declaration with file, scope, signature, and commit |
| Symbol references | Resolved symbol with a compact reference set | High-fan-out symbol or unresolved syntactic name requiring broad candidates | Distinguish resolved references from name-only matches |
| Impact tree | Leaf symbol with no dependents | High-fan-out changed symbol whose dependents span modules/files | Return transitive dependents, relationship path, and depth; validate against a reference traversal |
| Changed symbols | Commit changing one small function | Merge commit with many file changes and shared ancestry | Stable, deduplicated symbol set per selected parent |
| Structural diff | Identical roots or one small leaf update | Large rewrite/move with little subtree reuse | Applying the diff yields the target structural hash |
| Context retrieval | One requested function with a small token budget | Broad request under the same strict token budget | Stay within budget and retain source locations/commit provenance |
| File/symbol history | Short linear history | Long history with branches, merges, and rename candidates | Preserve commit ancestry and report ambiguity instead of guessing |

For symbol lookup, measure an indexed hit separately from a miss. A miss that
falls back to scanning is a different algorithmic path and must be reported as
such. Define best and worst cases from corpus characteristics (scope size,
fan-out, history length, and cache state), not by cherry-picking isolated times.

### Symbol and impact semantics

The first benchmark tier can use syntactic declarations/references extracted from
Tree-sitter. It must label name matches as syntactic candidates; equal identifier
text does not prove that two nodes refer to the same symbol. A later semantic tier
may use compiler or language-server resolution and must be benchmarked separately.

Define the impact tree as a bounded, explainable traversal from changed symbols
through known dependency edges (for example: references/calls, then dependents of
those symbols). Record edge kinds, maximum depth, visited-node limits, and whether
the graph is syntactic or semantically resolved. Measure both the time to build
or update the impact index and the query time to traverse it; do not combine them
into one latency.

For every benchmark operation, include a baseline that performs the same task
without FastCQ (for example, repository search plus parsing, or a direct AST scan).
Report latency and output-size reduction separately. Agent usefulness should be
measured by context bytes/tokens returned for the same task, not inferred from
database size alone.

## Semantic index model

Keep the semantic index in the same embedded database as the structural data for
each repository. Its tables are optional and rebuildable. The structural reader
can reconstruct an AST independently of the semantic analyzer. Create and
populate the semantic tables when indexing is enabled so a structural-only
benchmark measures the base database.

| Planned record | Identity and purpose |
| --- | --- |
| Analysis | Analyzed revision or immutable working-tree snapshot, analyzer version, and fingerprint of build configuration and dependencies used for resolution |
| Symbol | Analysis ID and analyzer symbol key. Keep the display name and declaration kind for lookup |
| Occurrence | Analysis ID, file path, exact source version, and byte range. Record the occurrence role, the resolved symbol when available, and a selector into the file AST when available |
| Semantic edge | Analysis ID, source symbol, target symbol, and relationship kind. Link to the originating occurrence when available so the agent can inspect the evidence |

The exact source version identifies the original bytes, for example by Git blob
ID, so byte ranges remain meaningful even when formatting changes leave the
normalized AST hash intact. An AST selector identifies a placement within a file
tree. Two identical functions can share a structural hash and still belong to
different symbols or occur at different positions. Syntactic name matches remain
candidates until an analyzer resolves them. External symbols can be represented
with their analyzer key and no local declaration.

Scope queries and edge endpoints to the same analysis. Publish a completed
analysis atomically so a query sees one consistent revision and configuration.
A change to an import or build configuration can invalidate semantic edges even
when the AST of the referencing file stays the same. Reuse edges only when their
resolution inputs remain valid.

Index symbol names by analysis for lookup and semantic edges by target for
reverse traversal. Impact queries follow those incoming edges and return paths
that explain the result. The semantic graph can contain cycles, so traversal
tracks visited symbols and enforces depth and result limits. The structural DAG
continues to represent reusable syntax independently.

Vector search can add a separate derived index. Each result points to a specific
occurrence or source chunk. Embeddings can be reused by exact model input and
model/configuration version. For storage benchmarks, measure physical bytes for
the structural database alone and with the semantic index enabled, using the
same revisions and source scope. Measure analysis build and update cost alongside
symbol lookup and impact latency. Include any vector index size separately.

This section defines the target schema. The current implementation persists
file-level ASTs and has yet to add revision identities or semantic tables.

## Deliberate limits

- This PoC stores a compressed, deterministic preorder AST encoding, not a
  succinct tree or Merkle DAG of reusable nodes.
- Deduplication occurs at whole-file structure granularity.
- The structural profile drops comments and whitespace, but preserves leaf token
  text, including identifiers, operators, and literals.
- Syntax-error nodes are indexed so an editor's temporarily incomplete buffer can
  still be represented.
- Rust, Go, TypeScript/TSX, and JavaScript/JSX are enabled. History ingestion and
  single-file historical lookup work; rename detection, symbol history, semantic
  impact graphs, structural diffs, remote MCP, remote structural sync, and
  lossless reconstruction are not implemented.

## Initial measurements

See [`../../reports/maat-history.md`](../../reports/maat-history.md) for the first
full-history run, physical file sizes after close, source-only Git object
comparison, and a live MCP edit/restore check. The report distinguishes measured
facts from the outstanding storage objective: the current database is smaller
than the whole Git pack, but larger than the packed Git objects for the indexed
source files alone.

## Run

```sh
cargo run --bin fastcq-mcp -- --root /path/to/repository
```

The default database is `cqdb/codebase-v2.cqdb` under the repository root. Use
`--db` to choose another location.

The process speaks MCP over stdio; diagnostics go to stderr. MCP tools are
`get_ast`, `get_commit_ast`, `stats`, and `refresh`.
