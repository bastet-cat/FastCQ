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
