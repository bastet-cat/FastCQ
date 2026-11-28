# ADR 0001: Live indexing and Git history in FastCQ

## Status

Accepted for the initial product architecture.

## Decision

Use Tree-sitter to create deterministic structural encodings for Rust, Go,
TypeScript/TSX, and JavaScript/JSX, BLAKE3 content identities,
Zstandard-compressed payloads, and a local Turso Database
file. FastCQ ingests the complete reachable Git history and
measure cold mapping throughput and physical storage against Git. Keep a live
filesystem listener in the Rust library for uncommitted edits. The embedding
application controls its lifecycle and consumes the library's query APIs.

## Rationale

The first implementation now validates history ingestion, file-level deltas,
single-file historical reads, and live edit reindexing. The format stores file
changes relative to a commit's first parent and deduplicates whole-file ASTs. The
Maat measurements show lower bytes than the whole `.git` directory, but larger
bytes than a Git pack containing only indexed source blobs. Therefore the core
storage hypothesis remains unproven and structural deltas or succinct trees
require further measurement.

## Consequences

The current code versions commits but cannot reconstruct source formatting or
the complete source tree for a revision. Tree-sitter grammar identity and the
encoding version are part of the structural hash domain; unversioned nonempty
databases are rejected rather than silently reinterpreted. The local database
API is not yet a backend abstraction. Storage claims must separate
compression/deduplication from information omitted by structural normalization
and compare against Git objects for the same indexed source scope.
