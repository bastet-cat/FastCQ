# FastCQ Index Sync HTTP API, version 1

This contract carries FastCQ structural index objects and Git refs between a
client and an Index Sync server. It does not transfer Git objects or the local
Turso database. The Go client implementation is in `bindings/go/syncapi`.

## Conventions

- Base URL is an HTTPS origin or HTTPS service prefix. Plain HTTP is allowed
  only for loopback development clients.
- Every request uses `Authorization: Bearer <token>` and
  `FastCQ-Protocol-Version: 1`.
- Repository IDs, operation IDs, and object IDs are URL path segments with
  letters, digits, `.`, `_`, and `-` only. A repository ID is configured by
  the client and remains stable when the Git remote URL changes.
- JSON is UTF-8. Object bodies are raw bytes, limited to 64 MiB.
- The server must authenticate and authorize every endpoint. It must scope
  manifests, operations, and objects to the repository ID.
- Object IDs are lowercase hexadecimal BLAKE3 hashes over the format ID and
  payload using the existing domain encoding:
  `BLAKE3("fastcq.sync-object.v1\0" || len64le(format) || format || len64le(payload) || payload)`.
- Successful mutations are idempotent for the same operation ID and content.
  Reusing an operation ID with different content returns `409`.
- A manifest is visible only after all listed objects have been received and
  verified and its ref preconditions still hold.

## Data shapes

```json
{
  "protocol_version": 1,
  "repository_id": "repo-identifier",
  "format_id": "fastcq-structural-v1",
  "refs": {"refs/heads/main": "<object-id>"},
  "objects": ["<object-id>"]
}
```

`refs` maps Git ref names to the corresponding FastCQ structural object ID.
Every ref target must occur in `objects`. The manifest is a complete inventory,
not a patch. `expected_refs` contains the old object ID for each updated ref; a
null value means the ref must not yet exist.

Errors use this JSON shape:

```json
{"code":"ref_conflict","message":"ref changed on server","retryable":false}
```

The client exposes the HTTP status alongside these fields as `APIError`.

## Endpoints

All paths are relative to `{base}/v1/repositories/{repository_id}`.

### `GET /manifest`

Returns the latest fully published manifest and an `ETag` header. An empty
repository returns `404` with `code: "manifest_not_found"`. Clients pull by
fetching this inventory, comparing its object IDs with local storage, then
downloading missing objects. The ETag is an opaque server version token.

### `POST /pushes`

Begins or resumes an upload operation.

```json
{
  "operation_id":"<stable-retry-id>",
  "manifest": {"protocol_version":1,"repository_id":"repo-identifier","format_id":"fastcq-structural-v1","refs":{},"objects":[]},
  "expected_refs": {"refs/heads/main":"<old-object-id>"}
}
```

Use JSON `null` as a value in `expected_refs` when a ref is expected to be
absent. The server validates the repository and format identity and checks ref
preconditions before returning the objects that need upload:

```json
{"operation_id":"<stable-retry-id>","upload_objects":["<object-id>"]}
```

The response is `409 ref_conflict` if an expected ref changed. Retrying the
same request with the same operation ID returns the same plan.

### `PUT /pushes/{operation_id}/objects/{object_id}`

Uploads one raw object payload with:

```http
Content-Type: application/octet-stream
X-FastCQ-Format: fastcq-structural-v1
```

The server computes the object ID, enforces the 64 MiB limit, and rejects a
format or hash mismatch. Repeating an identical upload succeeds; different
bytes for an existing ID return `409 object_conflict`. Success returns `204`.

### `POST /pushes/{operation_id}/complete`

Publishes the complete manifest atomically after verifying all objects and
rechecking ref preconditions. Request body is `{}`. Success returns:

```json
{"operation_id":"<stable-retry-id>","manifest_etag":"<etag>","ref_count":1}
```

Repeating a completed operation returns the same result. Missing objects return
`409 objects_missing`; changed refs return `409 ref_conflict`.

### `GET /objects/{object_id}`

Returns raw object bytes with `Content-Type: application/octet-stream` and
`X-FastCQ-Format`. Unknown objects return `404 object_not_found`. The client
checks the size; the FastCQ storage adapter verifies the content-addressed ID
before accepting the object locally.

## Status codes

| Status | Meaning |
| --- | --- |
| `200` | Read or operation completed |
| `201` | Push operation created |
| `204` | Object accepted |
| `400` | Invalid JSON, ref, ID, or manifest |
| `401` / `403` | Missing/invalid credentials or unauthorized repository |
| `404` | Manifest or object not found |
| `409` | Ref conflict, incomplete upload, operation ID reuse, or hash conflict |
| `413` | Request/object too large |
| `429` | Rate limited; retry according to `Retry-After` |
| `5xx` | Server failure; retry with the same operation ID |

The client does not retry mutations automatically. The caller retries transient
errors with the same operation ID and applies backoff, honoring `Retry-After`.

## Git workflow mapping

- After a successful local commit, index that exact commit locally.
- Since Git has no client `post-push` hook, a `fastcq-git push` wrapper runs
  `git push` and starts `POST /pushes` only after Git exits successfully.
- After `git pull` completes, read the manifest and fetch missing objects.
- Git ref updates and index publication are separate transactions. The client
  must report sync failure without undoing a successful Git push or pull; a
  later invocation can resume synchronization.
