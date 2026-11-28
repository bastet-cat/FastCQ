> **Registro histórico:** os comandos e medições MCP abaixo pertencem a um harness anterior, já removido. O watcher de arquivos permanece como API da biblioteca.

# FastCQ first full-history run: `maat`

> **Engine correction:** this original run and the metrics below used the `libsql`
> crate, not Turso Database. They are retained as a libSQL baseline and must not
> be presented as Turso results. The Turso Database rerun is recorded separately
> below and in `reports/database-comparison.md`.

Run date: 2026-11-27  
Repository: `/home/euclidesokamoto/projects/maat`  
FastCQ database: `cqdb/codebase-v2.cqdb` (format `fastcq-ast-v2`)  
Git `HEAD`: `0922d21a0f6951364d80661145998038fd546a27`  
Git version: 2.56.1  
Host: Fedora 45, x86_64; Rust/Cargo 1.100.0

## What was indexed

FastCQ traversed the commits reachable from the repository's refs and recorded
405 commits, 413 parent edges, and 165 refs (4 local branches, 13 remote refs,
146 tags, and 2 other refs). The history includes 9 merge commits. The independent
validator compared the commit OIDs, ordered parent links, and ref targets with
Git; they matched. It also compared supported file states against Git trees for
404 commits with supported files and found no differences. The initial commit
contains no files in the currently supported languages.

The parser handled Rust, Go, TypeScript/TSX, and JavaScript/JSX. In this repository
the history contained Go, JavaScript, and TypeScript inputs; Rust had no indexed
blobs. The final working tree scan indexed 740 files. Across reachable history,
FastCQ parsed 5,663 blob/language pairs, covering 5,651 distinct Git blob OIDs,
and processed 93,452,030 source bytes. There are 5,638 unique normalized
whole-file structures and 6,561 file-state changes. File changes are stored
against the first parent; historical lookup follows that chain lazily.

## Cold-ingestion measurements

| Metric | Result |
| --- | ---: |
| Commits ingested | 405 |
| Blob/language parses | 5,663 |
| Source bytes processed | 93,452,030 bytes |
| Cold mapping duration | 20,211 ms |
| Throughput | 4,623,820 bytes/s (4.41 MiB/s) |
| Current working-tree files | 740 |
| Unique structural encodings | 5,638 |
| Structural payload before Zstandard | 236,865,705 bytes |
| Structural payload after Zstandard | 37,787,522 bytes |
| File-state delta records | 6,561 |

The database file was 44,134,400 bytes after the ingestion/listener process
closed; its WAL and shared-memory sidecars were gone. During the cold run,
`stats` counted 51,727,472 bytes including the active WAL. Measurements below
use the closed database. The pre-existing `cqdb/codebase.cqdb` from the earlier
working-tree experiment was preserved and is not opened by this run; it is not
included in the FastCQ v2 size. A pre-optimization experiment that stored full
file states used 1,096,630 state rows and a 386,207,744-byte database; that
experiment was removed after measuring it.

## Storage comparison

Git's `.git` directory measured 129,995,679 bytes. Its pack and index files
measured 127,484,696 bytes. To create a source-scope baseline, the 5,651 distinct
Git blob OIDs referenced by FastCQ were packed into a temporary Git pack; that
pack measured 9,256,417 bytes.

| Baseline | Baseline bytes | FastCQ as % of baseline | Difference |
| --- | ---: | ---: | ---: |
| Entire `.git` directory | 129,995,679 | 33.95% | FastCQ is 66.05% smaller |
| Git pack plus index | 127,484,696 | 34.62% | FastCQ is 65.38% smaller |
| Git pack of the indexed source blobs | 9,256,417 | 476.80% | FastCQ is 376.80% larger |

The whole-repository comparison is not like-for-like: Git includes every tracked
file type, while FastCQ indexes only the four supported source-language families.
The source-only Git pack is the more relevant comparison for the indexed scope.
On that baseline, FastCQ **does not meet its storage-reduction objective**. The
AST encoding discards comments and formatting but still occupies about 4.77 times
the Git pack for those source blobs. The total `.git` comparison must not be
presented as proof that structural storage is more compact than equivalent Git
objects.

## Historical query latency

The MCP server was measured warm, with 30 requests per case, for the same small
file (`internal/clock/clock.go`). The fast case queried the commit that changed
the file; the inherited case queried `HEAD`, where the nearest change is 319
first-parent steps back. Times include MCP request/response and AST decoding.

| Case | p50 | p95 | Samples |
| --- | ---: | ---: | ---: |
| Exact commit containing the file change | 0.384 ms | 0.495 ms | 30 |
| `HEAD`, inheriting the file state across 319 commits | 0.777 ms | 0.910 ms | 30 |

These measurements cover single-file AST reads, not symbol lookup or impact
analysis. The query capabilities and follow-up measurements added later are
recorded below.

## Live reindex validation

With the MCP listener running against the final database, the validation appended
a temporary Go declaration to `internal/updater/replace_unix.go`. `get_ast` then
returned a different structural hash, and the MCP statistics changed as follows:

| Metric | Before edit | During edit | After restoring original bytes |
| --- | ---: | ---: | ---: |
| Unique structures | 5,638 | 5,639 | 5,638 |
| Encoded AST bytes | 236,865,705 | 236,866,027 | 236,865,705 |
| Compressed payload bytes | 37,787,522 | 37,787,777 | 37,787,522 |
| Database plus live sidecars | 44,167,168 | 44,179,560 | 44,191,920 |

After restoring the exact original file bytes, the structural hash matched the
historical `HEAD` AST again. The target repository's tracked-file diff remained
empty. The live size includes WAL growth and can continue to increase after the
logical state returns to baseline; closing the listener removes the sidecars and
leaves the 44,134,400-byte database file. Only its `cqdb/` database directory is
untracked.

The listener coalesces supported-file events, starts watching before its initial
working-tree scan, and performs a full reconciliation after watcher errors. A
separate earlier test caught and fixed dropped events from a saturated queue.

## Reproduction

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
cargo test --release --all-targets
cargo build --release --bin fastcq-mcp
target/release/fastcq-mcp \
  --root /home/euclidesokamoto/projects/maat \
  --db /home/euclidesokamoto/projects/maat/cqdb/codebase-v2.cqdb \
  --ingest-only
```

The cold-ingestion metric is captured once in `ingestion_runs`; unchanged
listener starts do not add zero-work ingestion runs. Git-object sizing and MCP
latency measurements use the commands and procedures described above and are
not currently emitted as a machine-readable benchmark report by the CLI.

## Follow-up: syntactic symbol queries

After the historical run, the current working-tree index added identifier
occurrences for 740 files: 1,277,800 occurrences. The first text-heavy table
layout grew the database to 319,954,944 bytes. It was replaced by integer path
and name dictionaries plus a compact occurrence table, and the old rows were
migrated transactionally. After close and compaction the database measured
95,236,096 bytes, an increase of 51,101,696 bytes (about 40 bytes per indexed
occurrence) over the 44,134,400-byte historical-only database. The MCP
compaction call reduced the closed database from 127,463,424 to 95,236,096
bytes (25.3%). This symbol index overhead is measurable and does not meet the
storage-reduction goal.

For context, the current 95,236,096-byte database is 73.26% of the entire
129,995,679-byte `.git` directory, or 26.74% smaller by raw size. It is
10.29 times the 9,256,417-byte pack of only the indexed source blobs. Neither
ratio is a like-for-like comparison: the current database includes historical
AST structures plus a present-day occurrence index, while the source-only pack
contains Git-compressed source blobs.

The index stores a BLAKE3 digest of each current file's raw bytes. A repeat
working-tree scan over the same 740 files completed in 0.05 seconds with
`changed=0`, avoiding a second parse and preserving all 1,277,800 occurrences.
The listener still reads and hashes each supported file to detect changes.

MCP latency was measured against the indexed working tree after warmup. Each
search case has 30 requests; impact has 5 requests. Measurements include the
stdio MCP round trip and JSON serialization.

| Query | Workload | p50 | p95 | Maximum |
| --- | --- | ---: | ---: | ---: |
| `find_symbols` | Scoped exact declaration (`Serve`) | 0.068 ms | 0.179 ms | 0.243 ms |
| `find_references` | High-frequency spelling (`err`), capped at 100 results | 2.042 ms | 6.770 ms | 9.013 ms |
| `impact_tree` | `Serve`, depth 2, capped at 30 nodes/edges | 1.399 ms | — | 2.023 ms |

The MCP protocol was exercised directly: `find_symbols` returned the expected
`pkg/codebaseplugin/protocol.go` declaration with byte range and
`working-tree; syntactic-name` provenance. Unit tests cover declaration and
reference lookup, two-level file impact, updates, deletions, and migration of
the earlier occurrence table. These are syntactic name matches, not resolved
symbol references. A direct `compact` MCP request preserved AST and symbol
results. The MCP `verify` tool also checked every stored payload/hash and its
database references, returning 5,638 structures, 740 files, 405 commits, and
1,277,800 occurrences. Fixtures confirm rejection of malformed compressed data,
a valid compressed payload with the wrong structural hash, oversized Zstandard
windows, and orphan database references. The search timings are warm
single-runner measurements, not a stable benchmark suite.

The live watcher was exercised again with a temporary declaration appended to
`pkg/codebaseplugin/protocol.go`. MCP `find_symbols` found the declaration
after the event, and the occurrence count moved from 1,277,800 to 1,277,801.
After restoring the original bytes, the declaration disappeared and the count
returned to 1,277,800. The tracked-file diff was clean after restoration.

The final source passed `cargo fmt --all -- --check`,
`cargo clippy --all-targets -- -D warnings`, and 16/16 debug and release tests.
An independent validator reran these checks and the Maat verification.

## Turso Database rerun

FastCQ was migrated to the official Rust `turso` crate (`0.9.0-pre.6`) and
reindexed from a clean database. This is the first measurement in this report
that actually uses the Turso Database engine; prior sections remain explicitly
identified as libSQL results. The output is stored separately at
`/home/euclidesokamoto/projects/maat/cqdb/codebase-turso-v1.cqdb` so the old
libSQL database is preserved. Its matching WAL is also retained and included in
the physical byte count.

| Metric | Turso result |
| --- | ---: |
| Commits / blob-language parses | 405 / 5,663 |
| Historical source bytes | 93,452,030 bytes |
| Historical ingestion | 19,315 ms; 4,838,313 bytes/s |
| Current files / occurrences | 740 / 1,277,800 |
| Initial working-tree scan | 74,764 ms |
| Full process wall time | 94.14 s |
| CPU user / system | 92.52 s / 1.03 s |
| Peak RSS | 702,060 KiB (~686 MiB) |
| Unique structures | 5,638 |
| Logical AST bytes / compressed AST payload | 236,865,705 / 37,787,522 bytes |
| Database base / WAL | 151,351,296 / 436,752 bytes |
| Total physical database bytes | 151,788,048 bytes |

After copying the base and WAL to the Maat repository, the release binary opened
that persisted database again. It reported 405 commits, 740 files,
1,277,800 occurrences, and `changed=0`; reopen plus no-op scan took 0.09 s wall,
with a 51 ms working-tree scan and 53,456 KiB peak RSS. Thus the copied Turso
database reopened and the already-indexed tree was not reparsed. The current
Turso `compact` operation prunes orphan rows but does not reclaim physical pages;
the file size includes the WAL and is not directly comparable to the closed,
VACUUM-compacted libSQL result above.

See [`database-comparison.md`](database-comparison.md) for the consolidated
three-database tables and scope limitations.

## Remaining limitations

- At the time of the recorded storage measurements, symbol and reference
  queries covered only the current working tree. The current implementation now
  persists Rust symbol/reference projections for reachable commits and exposes
  exact-name history; compiler-resolved references remain unimplemented.
- Impact traversal follows matching identifier spellings across files and can
  include false connections; structural diffs, directory-wide historical
  reconstruction, and complete tree-root verification are not implemented.
- Merge ancestry is stored, but historical file lookup follows the first parent.
- Only one structural fidelity profile exists. It omits comments/formatting and
  does not support byte-exact file reconstruction.
- The storage result is larger than the source-only Git object baseline; delta
  encoding applies to file-state references, not to changed AST contents.
- No SQLite backend comparison, machine-readable query percentile export,
  general schema migrations, adaptive checkpoint policy, or complete
  reachability-based garbage collection. Occurrence-table migration and database
  compaction are implemented and measured above.

## Current FastCQ implementation run — 2026-11-27

The previous sections retain measurements from earlier implementations. The
table below records the current Rust workspace after replacing per-commit file
materialization with compressed file-change packs and AST mappings by Git blob.

| Metric | Current run |
|---|---:|
| Reachable commits | 405 |
| Logical file states across history | 1,202,667 |
| Unique Git blobs parsed into ASTs | 5,498 |
| Source bytes parsed | 91,872,645 B |
| Cold historical ingestion | 25,152 ms |
| Throughput over parsed source bytes | 3,652,735 B/s |
| Historical database including WAL | 90,133,152 B |
| History plus current HEAD snapshot including WAL | 113,860,680 B |
| Maat `.git` physical reference | 129,995,679 B |
| Combined database as a share of `.git` | 87.6% |

The combined database is 12.4% smaller than `.git` in this specific run. This
is a size reference, not a lossless comparison: FastCQ stores ASTs for supported
source files and structural metadata, while discarding formatting and comments
in the selected profile. The previous per-commit materialization was
747,672,336 B and took 114,997 ms; the current historical representation used
90,133,152 B and took 25,152 ms, an 87.9% reduction in history storage and a
78.1% reduction in elapsed time for this repository and environment.

The AST query returned `cmd/maat/codebase_cmd.go` at HEAD and at the first commit
containing that path, with distinct structural hashes and bounded output. The
current-worktree no-op run scanned 746 source files (12,855,793 B), reused 745
AST payloads, parsed zero files, and took 1,367 ms. Its current-only database
was 20,742,864 B including WAL. Twenty warmed AST query samples measured p50
337 µs, p95 425 µs, and p99/max 492 µs. CPU is unavailable from this harness.

The up-to-date task statuses and acceptance gaps are recorded in
[`implementation-validation.md`](implementation-validation.md). The baseline
Turso/SQLite run uses synthetic BLOBs and is recorded in
[`storage-engine-baseline.md`](storage-engine-baseline.md); it is not a
production-schema comparison.
