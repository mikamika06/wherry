# wherry-s3: design notes

S3 and S3-compatible storage (AWS, MinIO, Cloudflare R2, Backblaze B2, Wasabi, DigitalOcean Spaces, Ceph RGW)
over reqwest with hand-written AWS Signature Version 4. No AWS SDK and no OpenDAL: the binary stays small and the
multipart upload, its part size and its resume are fully under our control.

## Modules

| File | What it does |
|---|---|
| `sigv4.rs` | Canonical request, string to sign, signing key, `Authorization` header. Pure functions over strings, so the published AWS vectors test them directly. |
| `endpoint.rs` | Parses `site.host` into an `Endpoint` (scheme, host, port, provider, region named in the host) and builds the URL, `Host` header and canonical URI for path or virtual-host style. |
| `client.rs` | One request: signing, sending, logging, the certificate prompt, region redirects, clock skew, retries of transient failures, and the mapping of S3 errors to `wherry_core::Error`. |
| `backend.rs` | `S3Backend`, the `Backend` implementation: listing, stat, transfers, multipart upload and its resume, copy, delete, checksums. |
| `xml.rs` | A small tree builder over quick-xml events (`Node { name, text, children }`), XML escaping, and the `encoding-type=url` decoder. |
| `time.rs` | `x-amz-date` formatting and ISO 8601 / RFC 1123 parsing without a date crate. |

`connect(site, ctx)` returns `Box<dyn Backend>` with the default options; `connect_with(site, ctx, S3Options)` returns the
concrete `S3Backend`, used by tests to lower the multipart threshold and part size, and to call S3 operations that are not
part of the `Backend` trait (`put_bucket_policy`, `list_uploads`, `list_parts`, `abort_upload`, `head_object`).

## Dependencies

- `reqwest 0.13`, `default-features = false`, features `rustls-no-provider`, `stream`, `http2` (the same line the WebDAV crate
  was asked to use, so the two share one reqwest build). TLS comes from `wherry_core::tls`: a rustls `ClientConfig` built
  with `client_config_builder(PromptingVerifier)` and the ring provider is handed to `ClientBuilder::tls_backend_preconfigured`
  (the 0.13 name of `use_preconfigured_tls`; it takes the `ClientConfig` by value). `cargo tree -i aws-lc-rs` and
  `cargo tree -i openssl-sys` find nothing. `rustls-no-provider` still pulls `rustls-platform-verifier` into the build graph,
  though it is never used at run time because the TLS config is preconfigured.
- S3 does not speak HTTP/2, so the client sets ALPN to `http/1.1` and calls `http1_only()`. The `http2` feature stays enabled
  only to keep the reqwest feature set identical to the WebDAV crate.
- `hmac 0.12` with the workspace `sha2 0.10`, `md-5 0.10`, `base64 0.22`, `hex 0.4` (same digest generation as the rest of
  the workspace). `quick-xml 0.41` (already in the lock file). `bytes`, `futures-util` (no default features) for the
  streaming request body.
- Redirects are switched off (`redirect::Policy::none()`): a signed request must not be replayed to another host by the
  HTTP library. Region redirects are handled explicitly (below).

## Endpoint and addressing

- `site.host` may be a URL (`http://127.0.0.1:9000`, `https://s3.eu-central-1.amazonaws.com`) or a bare host; a bare host
  uses `https`, or `http` when `site.insecure_http`. The port comes from the URL, else `site.port`, else the scheme default.
  A path in the URL is ignored. Empty host or `s3.amazonaws.com` means AWS.
- AWS hosts are recognised in all usual forms (`s3.<region>`, legacy `s3-<region>`, `s3.dualstack.<region>`, `s3-fips.<region>`,
  `s3-external-1`, China `amazonaws.com.cn`). For AWS the request host is rebuilt from the bucket's region,
  `<prefix>.<region>.<suffix>`, so one site works for buckets in any region. Other `amazonaws.com` hosts (Transfer
  Acceleration, VPC endpoints) are used as given, with virtual-host style.
- Region: `site.s3_region`, default `us-east-1`. When the host names a region (AWS, `s3.<region>.wasabisys.com`,
  `s3.<region>.backblazeb2.com`, `s3.<region>.scw.cloud`, `<region>.digitaloceanspaces.com`, `<region>.linodeobjects.com`)
  and the site region is empty or the default `us-east-1`, the host's region wins. Cloudflare R2 gets `auto`.
- URL style `Auto`: path style for IP addresses, hosts with an explicit port, `localhost`, and non-AWS hosts; virtual-host
  style for AWS and for the providers that require or prefer it (Alibaba OSS, Tencent COS, DigitalOcean Spaces, Google
  Cloud Storage). Even in virtual-host style a bucket that is not a valid DNS label (uppercase, underscores) uses path style,
  and on HTTPS so does a bucket with dots (the provider's wildcard certificate does not cover `a.b.s3...`). An explicit
  `VirtualHost` setting is honoured except for IP hosts and non-DNS bucket names.
- Keys are percent-encoded byte by byte with the SigV4 rules: everything except `A-Z a-z 0-9 - _ . ~` and `/` becomes `%XX`
  (uppercase hex), so spaces, `+`, `%`, `#`, `?`, quotes and UTF-8 are safe. The same string is used in the URL and in the
  canonical request, so the URL parser has nothing left to re-encode. Query strings are sent in canonical form (sorted, every
  name and value encoded, `uploads=` for empty values).
- The `Host` header is set explicitly to the same `host[:port]` that is signed.

## Signing

- `x-amz-date`, `x-amz-content-sha256` and `host` are always signed, plus every header the request carries (`range`,
  `content-type`, `content-md5`, `x-amz-*`). Header values are trimmed and inner whitespace collapsed; repeated names are
  joined with commas.
- Payloads are signed with their real SHA-256, not `UNSIGNED-PAYLOAD`: bodies are buffered anyway (a single PUT below the
  threshold, or one multipart part), and the server must verify the hash, which gives end-to-end integrity on plain HTTP too.
  SHA-256 runs in `spawn_blocking` for bodies of 1 MiB and more. With SHA extensions (Zen 3, Apple silicon) 8 MiB takes
  about 5 ms.
- `Content-MD5` is added to small control bodies (CompleteMultipartUpload, bucket configuration, bucket policy), which some
  APIs require, and to anonymous uploads (no signed hash there). It is not added to signed object data: the signed SHA-256
  already covers it and MD5 was the slowest step (66 ms per 8 MiB in a debug build, 15 ms in a release build on Linux).
- Anonymous sites (`AuthKind::Anonymous`, or an empty access key) send unsigned requests without any `x-amz-*` headers.
  `AuthKind::Ask` asks `Prompter::secret` unless the site already carries a secret.
- `RequestTimeTooSkewed`: the client takes the server's `Date` header, stores the offset, and retries once with corrected time.
- The secret, the signing key and the `Authorization` header are never logged. `Credentials` has a `Debug` that prints `***`.
  A test checks that the log contains no secret, `Signature=` or `Credential=`.

## Requests, retries and errors

- `ctx.timeout` is the connect timeout; the read timeout is `max(ctx.timeout, 60 s)` (per read, not per request, so long
  downloads are fine). Idle pooled connections are dropped after 15 s, below the usual S3 keep-alive limit.
- Every request is logged as a command line (`GET /bucket/key?list-type=2&...`) and a response line (`200 OK`, or
  `403 AccessDenied: message` as an error line).
- Transient failures are retried inside the client up to 3 times with 200, 400 and 800 ms pauses: HTTP 5xx and 429,
  `SlowDown`, `InternalError`, `RequestTimeout`, throttling codes, and transport errors other than timeouts. Requests that
  are not idempotent (CreateMultipartUpload, CompleteMultipartUpload) are not retried after a transport error. Errors that
  survive the retries reach the engine as `Connection`/`Timeout`, which it retries with a new connection.
- Region: a 301, 307 or 400 response, or the codes `PermanentRedirect`, `AuthorizationHeaderMalformed`,
  `IllegalLocationConstraintException`, carrying a region (header `x-amz-bucket-region`, XML `<Region>`, or a region that
  can be read from XML `<Endpoint>`) is retried once in that region, and the region is remembered for the bucket. On non-AWS
  endpoints (one server, one region) it also becomes the default region; for a request without a bucket it always does.
  MinIO with `MINIO_SITE_REGION=eu-west-1` accepts ListBuckets signed for `us-east-1` but rejects bucket requests with
  `AuthorizationHeaderMalformed` and `<Region>eu-west-1</Region>`; the test `region_mismatch_is_retried_and_remembered`
  checks that exactly one request is rejected.
- Error mapping: `AccessDenied`, `AllAccessDisabled`, `AccountProblem` -> `PermissionDenied`; `InvalidAccessKeyId`,
  `SignatureDoesNotMatch`, token and security-header errors, `AuthorizationHeaderMalformed` that could not be fixed by a
  region retry, `RequestTimeTooSkewed` that persists -> `Auth`; `NoSuchKey`, `NoSuchBucket`, `NoSuchUpload` -> `NotFound`;
  `BucketAlreadyExists`, `BucketAlreadyOwnedByYou` -> `AlreadyExists`; `BucketNotEmpty` -> `Other("directory not empty")`;
  `NotImplemented`, `MethodNotAllowed`, 405, 501 -> `Unsupported`; transient codes -> `Connection`; then by status:
  401 `Auth`, 403 `PermissionDenied`, 404 `NotFound`, anything else `Other` (not retryable). Network errors -> `Connection`,
  timeouts -> `Timeout`. HEAD responses have no body, so a HEAD 403 is always `PermissionDenied` (a wrong secret is caught at
  connect time by the ListBuckets probe, which has a body).
- S3 can answer CopyObject, UploadPartCopy and CompleteMultipartUpload with `200 OK` and an `<Error>` body; `send_xml` and
  `send_empty` turn such bodies into errors.
- Certificates: on a transport error the client calls `tls::ask_about_rejected_cert`. If the verifier rejected a certificate,
  the user is asked; on accept the request is repeated (the verifier now finds the fingerprint in the `TrustStore`), on
  reject the result is `CertRejected`. The verifier's trust key is the endpoint host and port, also for virtual-host
  bucket subdomains.

## Connect

`connect` builds the client and probes: ListBuckets first. `Auth`, `Connection`, `Timeout`, `CertRejected` and `Protocol`
(for example an HTML page instead of S3 XML) fail the connection. `AccessDenied` is normal for keys limited to some
buckets and for anonymous access, so then, if `site.remote_dir` names a bucket, the probe lists one key of that bucket
(which also settles its region); other errors there are logged and the connection is kept.

## Backend semantics

Paths are `/bucket/key...`; `/` is the account.

- `home()`: `site.remote_dir` normalised, else `/`.
- `list("/")`: ListBuckets (following `ContinuationToken` if the server paginates), buckets as `Dir` with the creation date.
- `list("/bucket/dir")`: ListObjectsV2 with `prefix=dir/`, `delimiter=/`, `encoding-type=url`, all pages.
  `CommonPrefixes` become `Dir`, `Contents` become `File` with size and `LastModified`. The `dir/` marker object is hidden.
  Names that are empty, `.` or `..` (keys like `a//b`) are skipped because they cannot be addressed as paths. An empty result
  without a marker is `NotFound` (S3 has no other way to say "no such directory").
- `encoding-type=url`: keys come back percent-encoded with `+` for space (the form botocore decodes with `unquote_plus`), so
  keys with characters that XML 1.0 cannot carry still list correctly. The decoder is used only when the response echoes
  `<EncodingType>url</EncodingType>`, so servers that ignore the parameter still work.
- `stat`: bucket = HeadBucket; key = HeadObject; on 404 a ListObjectsV2 with `prefix=key/` and `max-keys=2` decides
  between `Dir` and `NotFound`.
- `download(offset)`: GET, with `Range: bytes=offset-` only when `offset > 0` (a `bytes=0-` range on an empty object gives
  416). 206 is checked against `Content-Range`; a server that ignores the range (200) has the first `offset` bytes skipped.
  416 at exactly the object size returns 0 bytes. The body is streamed chunk by chunk into the sink with progress per chunk.
- `upload`: below `multipart_threshold` (default 16 MiB) a single PUT; from the threshold up a multipart upload. The
  part size is `part_size_for(total, min_part_size)`: `ceil(total / 10 000)` rounded up to whole MiB, at least
  `min_part_size` (default 8 MiB, the tests use 5 MiB, the S3 minimum). It depends only on the total size, so a later run
  can check that unfinished parts were made by the same rule. 5 TiB gives 525 MiB parts and 9 987 parts. The part size is
  stored as `x-amz-meta-wherry-part-size` on CreateMultipartUpload. Content-Type is guessed from the extension
  (a small table; S3 would otherwise store `binary/octet-stream`). Each part is read into memory (one part at a time),
  uploaded, and its ETag kept; then CompleteMultipartUpload.
- Upload progress: the body is a stream of 64 KiB slices of the buffered part that counts slices as hyper pulls them;
  `send_tracked` polls the counter every 100 ms while the request runs and reports the difference. A retried part restarts
  the counter at zero and reports nothing until it passes what was already reported, so progress never double counts.
- Resume: `upload_resume_offset(path, total)` (overridden) returns 0 below the threshold. Otherwise it runs
  ListMultipartUploads with `prefix=key` (exact key match, newest first), then ListParts for each candidate. A candidate is
  accepted when part 1 has the deterministic size for `total`; the offset is the sum of the contiguous parts 1..k that
  are full-size (or the final short part, if it is exactly the rest). The found upload is cached, and `upload(path, offset)`
  checks that the offset matches and continues with part k+1 in the same upload ID. Without a cache entry (another
  connection) it searches again. An interrupted upload is never aborted by the failure itself; a new upload from offset 0
  of the same key first aborts every unfinished upload of that key (only multipart uploads do this, so small files cost
  no extra request). Downloads resume with Range.
- `mkdir("/bucket")`: CreateBucket with `LocationConstraint` unless the region is `us-east-1` or `auto`.
  `mkdir("/bucket/dir")`: PUT of an empty `dir/` object (`application/x-directory`).
- `remove_dir`: bucket = DeleteBucket (`BucketNotEmpty` -> "directory not empty"); directory = ListObjectsV2 with
  `prefix=dir/`; anything besides the marker -> "directory not empty"; else delete the marker. A directory that exists only
  through its contents has no marker and vanishes with its last object, so removing it when nothing is left succeeds
  (that is what `remove_recursive` needs).
- `remove_file`: DeleteObject (S3 answers 204 for missing keys too, so a missing file is not an error).
- `rename`: files only (`caps().rename_dirs = false`; a directory gives `Unsupported`). HeadObject, then CopyObject with
  `x-amz-metadata-directive: COPY` up to `copy_part_threshold` (default 5 GiB, the CopyObject limit), above that a multipart
  copy with UploadPartCopy ranges (content type and `x-amz-meta-*` carried over, the part size stored again), then
  DeleteObject of the source. Works across buckets.
- `checksum`: HeadObject. ETag without `-` and not SSE-KMS (`x-amz-server-side-encryption: aws:kms*`) or SSE-C
  (`x-amz-server-side-encryption-customer-algorithm`) -> `HashKind::Md5`. ETag `<md5>-N` -> `HashKind::S3MultipartMd5`
  when `x-amz-meta-wherry-part-size` gives exactly N parts for the object size, or when N is 1 (any part size of at
  least the object size gives the same value, so the object size is used). Otherwise `None`: the part size of an object
  uploaded by another tool cannot be inferred exactly. `caps().checksum = Some(Md5)`.
- `chmod`, `set_mtime`: unsupported (trait defaults). `caps()`: resume both ways, no chmod, no mtime, no directory rename,
  `empty_dirs = true` (markers).

## Test server: MinIO built from source

- MinIO's community binaries are gone (dl.min.io answers 410, the GitHub project is archived). `scripts/test-env/s3.sh` builds
  the last release, **`RELEASE.2025-10-15T17-29-55Z`** (`github.com/minio/minio@RELEASE.2025-10-15T17-29-55Z`, module
  version `v0.0.0-20251015172955-9e49d5e7a648`), with `go install -p 4 -trimpath`, `CGO_ENABLED=0`, `-ldflags "-s -w"`, under
  `nice -n 10`, into `$WHERRY_TEST_ENV/bin/minio`, and writes `minio.version` next to it (`minio <tag> <os>/<arch>`) so a
  second run does nothing. Built with Go 1.25.2 on macOS arm64 (a few minutes each, host and cross build). The script uses a
  throw-away `GOPATH` but the normal module and build caches, so `~/go/bin` is not touched.
- Linux: `scripts/test-env/s3.sh cross linux amd64 <file>` cross-compiles on the Mac (110 MB static binary); it was copied to
  `.test-env/bin/` on the Linux machine together with `minio.version`. On Linux the script uses that prebuilt binary,
  or builds it if Go is installed, and otherwise fails with what to do.
- `wherry_testkit::minio`: `Minio::start()`, `Minio::start_tls()`, `Minio::launch(MinioConfig { tls, region })`. It runs
  `minio server <tmp>/data --address 127.0.0.1:<port> --console-address 127.0.0.1:<port2> --certs-dir <tmp>/certs` with
  `MINIO_ROOT_USER`/`MINIO_ROOT_PASSWORD`, `MINIO_UPDATE=off`, `MINIO_CI_CD=1`, and `MINIO_SITE_REGION` when a region is
  given. `--certs-dir` is always passed so MinIO never creates `~/.minio`. Readiness over plain HTTP: `GET
  /minio/health/ready` must answer 200, and an anonymous `GET /wherry-probe?location` must answer something other than
  503 and, when a region is set, carry `<Region>{region}</Region>`. The health check alone was not enough: it answers
  200 while the S3 API still returns 503 `XMinioServerNotInitialized`, and there is a short window after that in which
  requests are served before `MINIO_SITE_REGION` is in force, so a request signed for `us-east-1` was accepted and
  `region_mismatch_is_retried_and_remembered` failed in 11 of 80 runs of the MinIO suite on a loaded Linux machine.
  With TLS the log must show the `API: https://` banner. For TLS a self-signed ECDSA certificate for
  `127.0.0.1` and `localhost` is generated with rcgen (ring provider, no default features) into `public.crt`/`private.key`.
  The server runs under `ServerProcess`, which kills it by PID on drop.
- `minio::shared()` hands out one server per test binary through an `Arc` kept in a `Weak` slot: tests running at the same
  time share it, and the last test to finish drops it, so no MinIO outlives the test run (a `static` server would never be
  dropped). Each test works in its own bucket. Startup takes about 0.5 s; MinIO uses about 250 MB RSS.
- If the binary is missing, every MinIO test panics with "minio not found ... run scripts/test-env.sh".

## Measurements

- Loopback throughput on a shared AMD EPYC 7B13 Linux machine (`throughput_on_loopback`, 64 MiB of pseudo-random data, default options so 8 MiB parts,
  one connection, timed with `Instant` around `upload`/`download`, run with `--nocapture`): before dropping Content-MD5 on
  signed data, upload 62 MiB/s in a debug build; after, about 190 MiB/s in the debug test build and 181 to 220 MiB/s in a
  release-like build (`--release` with `lto=false`, 16 codegen units); download 840 to 910 MiB/s. On the Mac (Apple
  silicon, debug test build, loaded by other builds): upload 245 MiB/s, download 3 183 MiB/s. For comparison
  `curl --aws-sigv4` with a single 64 MiB PUT (`UNSIGNED-PAYLOAD`, no multipart) took 0.14 to 0.16 s against the same MinIO
  build; most of the gap is MinIO's multipart path (part files plus the merge on Complete) and its server-side SHA-256 check.
- The whole integration suite (16 MinIO tests including 1 005 objects for pagination, a 23 MiB interrupted and resumed
  upload, a 13 MiB multipart copy, and a TLS server) runs in about 2.5 s on Linux.
