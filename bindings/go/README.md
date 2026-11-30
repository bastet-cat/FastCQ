# FastCQ Go binding

This package wraps FastCQ's C ABI with cgo. It currently builds native
artifacts for Linux and macOS on `amd64` (x86_64) and `arm64` (Apple Silicon
and Linux ARM64). The module targets Go 1.27.4.

## Build prerequisites

- Go 1.27.4 or newer, Rust stable, Cargo, and rustup.
- Linux: `build-essential` (GCC, make, and the C development headers).
- macOS: Xcode Command Line Tools (`xcode-select --install`).
- cgo enabled (`CGO_ENABLED=1`).

The build is native: run it on the same OS and architecture as the resulting
application. The Rust library and Go package must use matching target triples.
The build helper installs the Rust target, compiles `libfastcq`, and places the
shared library in `bindings/go/lib/<GOOS>_<GOARCH>`:

```sh
cd bindings/go
make build
```

The generated library is ignored by Git. Package it next to the resulting
application executable (`libfastcq.so` on Linux or `libfastcq.dylib` on macOS)
so the platform loader can find it at runtime. Each release must include the
native library for its target OS and architecture.

## Session lifecycle

Maat passes the database path derived from the repository remote and its index
storage root separately. Open one client for the application process; create a
watcher when a repository session becomes active and stop it when that session
ends. Closing the client stops any remaining watchers.

```go
import "github.com/bastet-cat/FastCQ/bindings/go"

func useFastCQ(databasePath, indexStorageRoot, repositoryRoot string) error {
    client, err := fastcq.Open(fastcq.Config{
        DatabasePath:     databasePath,
        IndexStorageRoot: indexStorageRoot,
    })
    if err != nil {
        return err
    }
    defer client.Close()

    watcher, err := client.WatchWorktree(repositoryRoot)
    if err != nil {
        return err
    }
    defer watcher.Stop()
	return nil
}
```

This first binding exposes worktree indexing, session-scoped watching, exact
symbol search, and bounded AST retrieval. It does not yet wrap every FastCQ
method or support Windows.

## Remote index synchronization client

`syncapi` is the Go client for the version 1 HTTPS contract documented in
[`docs/remote-sync-http-api-v1.md`](../../docs/remote-sync-http-api-v1.md). It
exchanges manifests and immutable objects; it never copies the local Turso
database. The Git command plugin can use this package after local indexing and
after successful Git push/pull operations. The matching server is not part of
this client change.

## Git lifecycle plugin

Build the command with the native library available for the target platform:

```sh
cd bindings/go
make build
```

Install repository-local hooks with the index root supplied by Maat. The plugin derives its database path from the repository remote:

```sh
./fastcq-git install --repo /path/to/repository \
  --index-root /path/to/index
```

For `git@github.com:acme/api.git`, the database is
`/path/to/index/github.com/acme/api/fastcq.cqdb`. Without a remote, it is under
`/path/to/index/local/<machine-name>/<repository-folder>/fastcq.cqdb`.

The installer preserves existing `post-commit`, `post-merge`, and
`post-rewrite` hooks and restores them on uninstall. Those events index
commits reachable from the repository's local refs; FastCQ reuses previously
indexed blobs. `fastcq-git push` and `fastcq-git pull` run the matching Git
command first and index only after Git succeeds. Use ordinary `git commit`,
`git push`, and `git pull` for the local hooks; ordinary push has no client-side
post-push hook.

The current plugin does not yet transfer index objects to or from a remote
server. That requires a FastCQ storage export/import adapter; the HTTP client
contract alone cannot extract portable objects from the local database.
