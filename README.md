# FastCQ

FastCQ is a Rust proof of concept for querying structural code history from a
local Turso Database file and exposing current files to an AI agent over MCP.
The listener watches the working tree and reindexes supported files on change.

## Run

Index a repository's reachable Git history and current working tree:

```sh
cargo run --release --bin fastcq-mcp -- \
  --root /path/to/repository \
  --db /path/to/repository/cqdb/codebase-turso-v1.cqdb \
  --ingest-only
```

Start the MCP listener (it also refreshes Git refs/history and current files):

```sh
cargo run --release --bin fastcq-mcp -- --root /path/to/repository
```

The default database is `cqdb/codebase-turso-v1.cqdb` under the repository root.
The engine-specific filename avoids reusing the older libSQL database.
Use `--db` to choose another location.
The process uses stdio for MCP and writes diagnostics to stderr.
This build uses the official `turso` crate, not `libsql`. Databases created by
the earlier libSQL PoC are rejected by the `fastcq-turso-v1` format marker; use
a new database path and reindex instead of opening the old file.

The planned remote workflow pairs a structural object store with a Git remote.
It will transfer missing immutable structural objects and commit/ref metadata
through push/pull; it will not copy the local Turso database or WAL. Local
indexing and queries remain available without a remote. The Git integration and
sync protocol are not implemented yet; see
[`docs/architecture/adr/0003-remote-structural-sync.md`](docs/architecture/adr/0003-remote-structural-sync.md)
for the consistency model, retry behavior, and validation gates.

The adapter avoids experimental `WITHOUT ROWID` and in-place `VACUUM` features.
`compact` prunes unreferenced rows but does not promise to shrink the database
file. A local database is intended to have one process owner.

## Current scope

- Git history ingestion for commits reachable from refs, including tags and
  multiple parents. Commit file changes are stored relative to the first parent;
  `get_commit_ast` resolves one file lazily through that ancestry.
- Tree-sitter grammars for Rust, Go, TypeScript/TSX, and JavaScript/JSX.
- Versioned structural encoding, whole-file deduplication, and Zstandard.
- MCP tools: `get_ast`, `get_commit_ast`, `find_symbols`, `find_references`,
  `impact_tree`, `stats`, `refresh`, `verify`, and `compact`.
- Current working-tree identifier index with compact name/path dictionaries and
  byte ranges. Raw content digests let repeat scans skip parsing unchanged files.
  Reference and impact results are syntactic name matches, not compiler-resolved
  symbols. Impact is a bounded file-level traversal; historical symbol queries
  are not implemented.
- Watcher reindexing for supported working-tree edits during an MCP session.

This does not yet implement semantic symbol resolution, structural diffs,
directory-wide historical reconstruction, semantic indexes, or lossless
reconstruction. See [`docs/requirements.md`](docs/requirements.md) for the
remaining requirements and [`reports/maat-history.md`](reports/maat-history.md)
for the measured `maat` run, its scope, and the comparison with Git.
