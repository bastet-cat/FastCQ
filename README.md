# FastCQ

FastCQ is a Rust library for indexing and querying a repository's current
working tree and reachable Git history in an embedded Turso database. Its file
listener is part of the library API; consumers own the process and lifecycle.
The library does not provide a standalone server or command-line application.

## Capabilities

- Index a working tree and incrementally reuse unchanged source files.
- Ingest commits reachable from local Git references, retaining ordered parents.
- Store and query normalized Tree-sitter ASTs for supported languages.
- Query exact symbol occurrences, ASTs, selected subtrees, and syntax node types.
- Query historical ASTs and search optional semantic projections with a
  caller-supplied embedding vector.
- Register logical repository identity, worktrees, and provider remotes.
- Watch a repository directory and publish complete snapshots after file
  changes, atomic saves, deletions, and watcher reconciliation.
- Persist each repository in its own Turso database selected by the embedding
  application.

## Library use

The caller creates the database store, indexes or watches a repository, and
chooses where the database lives:

```rust,no_run
use std::{error::Error, path::PathBuf};

use fastcq::{FastCq, FastCqConfig};

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let repository = PathBuf::from("/path/to/repository");
    let index_storage_root = PathBuf::from("/path/to/storage");
    let database = index_storage_root.join("provider/owner/codebase.cqdb");
    let fastcq = FastCq::open(
        FastCqConfig::new(database).with_index_storage_root(index_storage_root),
    )
    .await?;
    fastcq.index_worktree(&repository, "current-worktree").await?;
    Ok(())
}
```

The public API intentionally hides application modules and storage adapters.
Use `FastCq::index_worktree` for a working tree and `FastCq::index_git_history`
for commits reachable from local Git refs. Query methods return owned facade
types and do not require callers to depend on Turso or Tree-sitter types.

For Go consumers, [`bindings/go`](bindings/go/README.md) provides a cgo wrapper
and native Linux/macOS builds for amd64 and arm64.

## Storage and history

Each repository database contains commit identities, ordered parent links,
refs, compressed file-change packs, and deduplicated AST objects keyed by
structural hash. File state is resolved lazily through first-parent changes.
AST mappings use Git blob identity and parser identity, so unchanged blobs are
not parsed or stored again for each commit. Merge ancestry is retained, while
the file-state resolver currently uses the first parent as its deterministic
base.

The current structural profile omits formatting and comments. Lossless parsing
can reconstruct source bytes in memory, but that profile is not yet persisted
and queried through the product API. Historical AST and snapshot storage are
separate logical modules in the same Turso file. Reference, impact, flow, and
structural-diff services are not yet part of the stable public facade. Sidecar
files are part of the physical database footprint and should be included in
backups and measurements.

## Development checks

```sh
cargo fmt --all -- --check
cargo check --all-targets
cargo test --all-targets
cargo clippy --all-targets -- -D warnings
```

Storage and ingestion measurement harnesses are development targets under
`benches/`; they are not shipped as product executables.

## License

FastCQ is distributed under the MIT License. Turso Database is an upstream
dependency; its authorship and license are recorded in
[`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).
