# fastcq-git

`fastcq-git` connects Git operations in a repository to local FastCQ indexing.
It requires Go with cgo enabled, the FastCQ native library for the target
platform, and Git on `PATH`.

## Build

From `bindings/go`:

```sh
make build
```

The package is written to `bindings/go/dist/fastcq-git`, with `fastcq-git` and
`libfastcq.so` (Linux) or `libfastcq.dylib` (macOS) in the same directory. Keep
them together when moving the package to another machine.

## Install

Give the plugin the repository path and Maat index storage root. The plugin
derives the database location from the Git remote; you do not provide a
database filename. Use an absolute path for the index root.

```sh
./fastcq-git install \
  --repo /path/to/repository \
  --index-root /path/to/index
```

For a remote such as `git@github.com:acme/api.git`, the database is created at
`/path/to/index/github.com/acme/api/fastcq.cqdb`. The plugin uses the current
branch's upstream remote when configured, otherwise `origin`, otherwise the
only configured remote. If there are multiple remotes and no `origin`, select
one explicitly with `--remote <name>`.

When the repository has no remote, the database path is
`/path/to/index/local/<machine-name>/<repository-folder>/fastcq.cqdb`.

Installation stores the index root and selected remote in the repository's
local Git config, then installs `post-commit`, `post-merge`, and `post-rewrite`
hooks. Existing hooks are preserved and run before FastCQ. The hooks index
commits reachable from local refs; FastCQ reuses previously indexed blobs.

## Use

After installation, ordinary `git commit`, `git pull`, and history rewrites
trigger local indexing through the hooks. To have the plugin run Git and then
index after success, use its wrappers:

```sh
fastcq-git push origin main
fastcq-git pull --rebase
```

Arguments after `push` or `pull` are passed to the corresponding Git command.
The Git operation runs first; an indexing error does not undo a successful Git
operation.

## Remove

```sh
fastcq-git uninstall --repo /path/to/repository
```

This removes FastCQ hooks, restores the hooks that were present before
installation, and removes the FastCQ paths from the local Git config.

## Current scope

This version indexes locally. It does not yet upload or download index data
when Git pushes or pulls. Remote synchronization needs the FastCQ storage
export/import adapter and the Index Sync server; the HTTP client contract is
documented in [`../../../../docs/remote-sync-http-api-v1.md`](../../../../docs/remote-sync-http-api-v1.md).
