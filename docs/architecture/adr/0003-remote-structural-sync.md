# ADR 0003: Synchronize structural history through a Git-style remote

## Status

Accepted as the product direction; protocol and implementation are future work.

## Context

FastCQ keeps a repository's working structural index in a local Turso Database.
The embedded engine uses its own journaling and recovery behavior. Its database
file and WAL are local persistence details; they are not a portable replication
format and must not be treated as a push payload. A local index can be rebuilt
from Git history, but a remote copy is desirable for backup, sharing, and fast
recovery without a full local reindex.

## Decision

Provide a remote structural store that works alongside a Git remote through a
Git integration supporting familiar `push` and `pull` workflows. Transfer
content-addressed, immutable structural objects and commit/ref metadata, not a
copy of the local Turso database. Push and pull should transfer only objects
missing at the destination/source, negotiated against the remote's advertised
refs and object roots. Objects may be batched into transfer packs, analogous to
Git packfiles, with an index/manifest that permits validation and resumable
transfer. The exact pack layout and compression are still open.

The remote object identity must be deterministic and domain-separated by at
least the structural format version, language, grammar identity/version,
normalization profile, and canonical object content. A repository manifest
must declare the supported object formats and roots. Commit records retain the
Git commit OID and ordered parent OIDs, including merge parents, and point to
the structural roots they describe. Mutable remote refs identify the currently
published branch/tag roots; structural objects remain immutable.

The local Turso WAL is not part of the remote protocol. It may be checkpointed
or retained according to local engine behavior, but remote restore reconstructs
or imports structural objects into a local Turso database and verifies their
hashes and references. It does not copy or attach a remote database file.
The remote service may use its own WAL, transaction log, or database engine
internally for durability; that is an implementation detail of the service and
is not exposed as a client-side synchronization requirement.

## Push/pull consistency model

The Git repository and structural remote are separate persistence systems, so
their reference updates cannot be assumed to be atomic. The first remote design
must make partial completion explicit and retryable:

1. Build a transfer manifest for the Git commits being pushed/pulled, their
   structural roots, required immutable objects, and format metadata.
2. Upload or download missing immutable objects; verify hashes, sizes, and
   parent/root references before making refs visible.
3. Update structural refs only after object validation. For push, publish them
   after the corresponding Git push is accepted; for pull, publish only after
   the Git refs and structural objects are available locally.
4. Record a durable sync state so interruption can resume idempotently. Report
   `in_sync`, `pending`, `incompatible`, or `corrupt` status to the user/agent.

This ordering prevents a visible structural ref from pointing to absent data,
but does not make the Git server and structural server a distributed atomic
transaction. If Git accepts a push and structural publication fails, Git is
authoritative for Git refs while FastCQ reports the structural sync as pending
and retries publication. A server-side Git hook or integrated Git/structural
service could later provide stronger atomicity, but is not assumed by this ADR.

## Candidate Git integration

Implement a Git-facing plugin/remote integration that associates a structural
remote with an existing Git remote. The exact mechanism remains open: a Git
remote helper, a Git client plugin, or explicit FastCQ commands invoked around
Git push/pull may be evaluated. The user-facing goal is a paired workflow; the
implementation must not silently claim success for one side when the other is
pending. Existing Git operations must continue to work if no structural remote
is configured or the service is unavailable.

## Integrity, security, and compatibility

- Authenticate and authorize repositories, refs, object reads, and writes.
- Validate object hashes, declared lengths, codecs, and format manifests before
  storing or decoding payloads; enforce decompression and resource limits.
- Use repository-scoped namespaces by default; do not introduce cross-repository
  deduplication as a requirement.
- Never execute code, hooks, or build scripts from received repositories.
- Reject incompatible grammar/format/profile identities explicitly. Preserve
  old immutable objects for reads while newer writers publish a new format.
- Treat object transfer as resumable and idempotent; garbage collection must
  retain objects reachable from published refs and active/pending transfers.
- Keep remote transport and service dependencies outside the local structural
  engine and its offline operation.

## Consequences

Remote replication becomes an object protocol and not byte-level replication of
the Turso file. The local database remains rebuildable, repository-portable,
and independent of remote availability. Push/pull can reuse structural objects
across commits without retransmitting complete snapshots. The protocol must
define authorization, leases/concurrent ref updates, retention/GC, negotiation,
resume, and format migration before production use. No remote server, Git
plugin, or synchronization API is implemented in the current product code.

## Validation required before production

- Round-trip push/pull of linear, branched, and merge histories into a clean
  local database and verify all structural roots.
- Repeated push/pull transfers zero already-present objects and is idempotent.
- Interrupt transfers at each phase, resume, and verify there are no published
  refs to missing/corrupt objects.
- Concurrent pushes use explicit ref leases/conflict results and never silently
  overwrite a newer ref.
- Simulate Git success with structural service failure and confirm visible
  `pending` state plus successful retry.
- Reject unsupported format/grammar/profile versions without corrupting either
  local database or remote refs.
- Measure transfer bytes, throughput, CPU, memory, resume time, and remote
  storage independently of the local Turso WAL and database size.
