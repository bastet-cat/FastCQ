# FastCQ Product Architecture

## Product objective

Map the complete reachable Git commit DAG for a repository, from its initial
commit through the selected refs, parsing each newly encountered source blob once
and recording each commit's file state. Changes should reuse unchanged blobs and
structural values. A library-owned filesystem listener maintains the current,
potentially uncommitted working-tree state for the embedding application. Its
filesystem events are invalidation signals: after a short debounce it reads
the current file state.

The implementation now ingests commits reachable from Git refs, stores commit
parents and refs, caches parsed source blobs, and records file changes relative to
the first parent. Historical file queries follow that ancestry lazily. This is a
file-level delta implementation; it does not yet reconstruct or verify an entire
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

This remote is a replication/recovery direction, not part of the local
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

### Semantic search for code

Semantic search means finding code by intent or conceptual similarity even when
the query and source use different words. It is distinct from exact symbol
lookup, syntactic reference search, and lexical/full-text search. A query such as
“where are credentials checked before an API request?” should retrieve relevant
functions based on embeddings while returning ordinary source locations and
symbol provenance.

The semantic index is derived and optional. A provider adapter turns a query or
code chunk into an embedding; neither model inference nor a network service is a
dependency of structural parsing, storage, or ordinary queries. Do not make
embeddings part of the AST hash or structural Merkle identity. Keep embedding
identity scoped by provider, model and model revision, dimensions, input
template, and chunker version so that vectors from incompatible configurations
cannot be mixed.

Chunk content identity should be reusable across commits when the canonical
embedding input is unchanged. Store its source references separately: Git
commit, path, source blob, language, AST hash, versioned AST selector, and
resolved symbol key when available. One reusable chunk may therefore point to
multiple locations. Search results must resolve back to a precise commit and
code location; stale chunks must not leak across a requested revision.

The retrieval flow is: select/construct symbol- or AST-based chunks, generate
embeddings through the configured provider, persist vectors in a derived index,
embed the natural-language query with the same model identity, retrieve nearest
chunks under repository/commit/path filters, and resolve hits to symbols and AST
context. Exact symbol lookup and semantic ranking can be combined as hybrid
retrieval, with provenance and ranking source reported separately. Semantic
search must not claim compiler-level symbol resolution unless a language
analyzer supplied it.

The current Turso crate is pinned to a pre-1.0 version. A test against the exact
pinned release (`0.9.0-pre.6`) now verifies storing vectors in a local database
and ranking results with cosine distance. This proves the exact-search path;
this codebase has not demonstrated an approximate-nearest-neighbor index, so
large-repository scaling still needs measurement. Keep the semantic index
behind an adapter so a rebuildable derived backend can be selected from measured
compatibility, latency, and storage results. The public facade can query stored
vectors when the caller supplies an embedding, but FastCQ does not generate
embeddings or expose a chunk-projection writer yet. The semantic store is opened
on demand so structural-only consumers do not initialize that optional schema.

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

Embedding search uses a separate derived index. Each result points to a specific
occurrence or source chunk. Embeddings can be reused by exact model input and
model/configuration version. For storage benchmarks, measure physical bytes for
the structural database alone and with the semantic index enabled, using the
same revisions and source scope. Measure analysis build and update cost alongside
symbol lookup, semantic retrieval, and impact latency. Include vector index size
separately.

This section defines the target schema. The current implementation keeps the
live worktree snapshot and Git-history data in separate logical stores in the
same Turso file. Revision identities and parent links exist for history; the
target revision-scoped semantic tables are not yet present.

## Deliberate limits

- FastCQ currently stores a compressed, deterministic preorder AST encoding, not a
  succinct tree or Merkle DAG of reusable nodes.
- Deduplication occurs at whole-file structure granularity.
- The structural profile drops comments and whitespace, but preserves leaf token
  text, including identifiers, operators, and literals.
- Syntax-error nodes are indexed so an editor's temporarily incomplete buffer can
  still be represented.
- Rust, Go, Python, Java, C#, C, C++, TypeScript/TSX, JavaScript/JSX, and SQL
  adapters are enabled. History ingestion and single-file historical lookup
  work. Rust APIs expose bounded syntactic impact and per-file historical
  structural diffs. Rename detection, persisted symbol history/impact
  relations, semantic retrieval, remote structural sync, and persisted lossless
  reconstruction are not implemented.

## Initial measurements

See [`../../reports/maat-history.md`](../../reports/maat-history.md) for the first
full-history run, physical file sizes after close, source-only Git object
comparison, and a live file-listener edit/restore check. The report distinguishes measured
facts from the outstanding storage objective: the current database is smaller
than the whole Git pack, but larger than the packed Git objects for the indexed
source files alone.

## Library integration

The embedding application chooses the repository root, database path, and
listener lifecycle through the stable `FastCq` facade. `FastCq::watch_worktree`
returns a Tokio task owned by the caller; query APIs expose owned facade types.
Application services and storage adapters remain private implementation
details. FastCQ has no standalone process or transport layer.
