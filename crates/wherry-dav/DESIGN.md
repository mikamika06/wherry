# wherry-dav: the WebDAV backend

`wherry_dav::connect(site, ctx)` returns a `Box<dyn Backend>` for `Protocol::WebDav` (http) and `Protocol::WebDavs` (https).
The code is split into `endpoint.rs` (site to URL, path encoding, href decoding), `client.rs` (one HTTP connection with
auth, redirects, timeouts and logging), `auth.rs` (challenge parsing, Basic, Digest), `props.rs` (PROPFIND and PROPPATCH
bodies, multistatus parsing, dates), `checksum.rs` (checksum properties and headers) and `lib.rs` (the `Backend`).

## 1. HTTP stack

- `reqwest = { version = "0.13", default-features = false, features = ["rustls-no-provider", "stream", "http2"] }`,
  the same feature set as the S3 crate, so both protocol crates share one reqwest build. `use_preconfigured_tls` is the
  deprecated alias of `tls_backend_preconfigured` in 0.13; we call the new name with an owned `rustls::ClientConfig` built by
  `wherry_core::tls::client_config_builder(PromptingVerifier)`. reqwest only recognises the config when its rustls is the
  same crate version as ours (0.23 in both). `cargo tree -i aws-lc-rs` and `cargo tree -i openssl-sys` find nothing.
- HTTP/1.1 only: ALPN is set to `http/1.1` and the client is `http1_only()`. A file client sends one request at a time per
  connection (`Backend` takes `&mut self`), so HTTP/2 multiplexing buys nothing, while hyper's HTTP/2 flow-control windows
  can slow large single-stream transfers. The `http2` feature is compiled in only to match wherry-s3.
- XML: roxmltree 0.21 (DOM, namespace aware, DTDs allowed, no entity expansion beyond the XML builtins). Dates: httpdate,
  with fallbacks for ISO 8601 and loose RFC 1123 forms. Digest hashes: md-5 and sha2 (SHA-256, SHA-512/256).
- No proxy: `no_proxy()`, so `HTTP_PROXY` and friends are ignored. Site-level proxy settings do not exist in v1.
- Redirects are followed by our own code, not by reqwest, because Digest binds the `uri` to the request target and reqwest
  cannot replay a streamed PUT body. Only same-origin redirects (same scheme, host and port) are followed, at most 5;
  a redirect to another origin is an error that names the new address ("use that address in the site settings").
  A redirect answer to a PUT is an error. The usual case, `/dir` to `/dir/`, is followed.
- Timeouts, all from `ctx.timeout` (20 s by default): TCP connect; waiting for response headers; every body chunk in
  either direction (a download that gets no data for that long fails with `Timeout`; an upload whose body the server stops
  reading fails the same way). After the whole PUT body has been handed over, the wait for the answer is
  `max(15 × ctx.timeout, 60 s)`, because Nextcloud-like servers assemble and scan big files before answering.
  reqwest's own `read_timeout` is not used: in 0.13 that timer runs from the start of the request to the response headers,
  so it would abort every upload that takes longer than the timeout.
- `Accept-Encoding: identity` on GET and HEAD. reqwest has no decompression features here, and a response with any other
  `Content-Encoding` is refused (`Unsupported`) rather than written to disk compressed.

## 2. Endpoint and paths

- `site.host` is a bare host (`cloud.example.com`, `[::1]`, `host:8443`) or a URL with a path
  (`https://cloud.example.com/remote.php/dav/files/bob/`). A scheme in `site.host` wins over the protocol
  (`https`, `davs`, `webdavs` mean TLS; `http`, `dav`, `webdav` mean plain), so a pasted URL always works.
  Port: `site.port` if non-zero, else the port in the URL, else 80 or 443.
- Backend paths are absolute, decoded server paths, e.g. `/remote.php/dav/files/bob/Documents`; the base path of the URL is
  not stripped. `home()` is `site.remote_dir` (normalised) if set, else the path of the URL in `site.host`, else `/`.
  `connect` probes the home directory with PROPFIND Depth 0, so a wrong `remote_dir` fails at connect with `NotFound`,
  and a host that answers PROPFIND with 200 (a plain web server) fails with `Unsupported("... does not look like a WebDAV server")`.
- Encoding: every byte outside the RFC 3986 unreserved set (`A-Z a-z 0-9 - . _ ~`) is percent-encoded, segment by segment.
  This is the safest choice for `%`, `#`, `?`, `+`, `&`, `;`, `=`, spaces and non-ASCII; IIS in particular rejects a raw `+`.
  Collections are addressed with a trailing slash (MKCOL, DELETE of a directory, MOVE of a directory, Depth 1 listings),
  because nginx's dav module refuses MKCOL and directory DELETE/MOVE without it. `stat` sends no slash, and the server's
  redirect to the slashed URL (Apache, mod_dir) is followed.
- Hrefs in a multistatus may be absolute URLs, absolute paths or relative to the request URL (resolved against the final
  URL after redirects). Each raw segment is percent-decoded on its own (lower- or upper-case hex, invalid escapes kept as
  literal text, invalid UTF-8 replaced), `.` and `..` raw segments are resolved, and empty segments (rclone sends `//m.txt`)
  are dropped. A listed name that decodes to `.`, `..`, or contains `/` or NUL is skipped and logged, because the engine
  joins names onto local paths. Duplicate names are dropped.
- The requested collection is removed from a listing by comparing decoded segments. When a reverse proxy rewrites the
  prefix so no href matches, the shortest href whose other entries are all its direct children is taken as the collection,
  and a single collection entry whose path ends with the requested path is the collection itself.

## 3. Authentication

- The first request goes without credentials. A 401 is answered by parsing every `WWW-Authenticate` header
  (RFC 9110 lists: several challenges per header, quoted strings with escapes, token68, unknown schemes skipped).
  Digest is preferred over Basic, and among Digest challenges SHA-512-256, then SHA-256, then MD5; `-sess` variants work.
  The chosen scheme is cached in the connection, so every later request carries credentials up front.
- Digest (RFC 7616): `qop=auth` (a challenge that offers only `auth-int` is not supported, because it needs a hash of
  the streamed body), legacy RFC 2069 when no qop is offered, `opaque`, `userhash=true`, `username*` for non-ASCII user
  names, a random 128-bit cnonce from the ring provider's `SecureRandom`, a nonce count per nonce, `stale=true` renews the
  nonce and repeats the request, and `nextnonce` from `Authentication-Info` is taken. The `algorithm` token is echoed
  exactly as the server sent it, and omitted when the server omitted it (RFC 2617 servers).
- Before a PUT, when the Digest nonce has been in use for more than 60 s, a PROPFIND Depth 0 on the parent refreshes it,
  because a streamed body cannot be replayed if the PUT itself meets a stale nonce. If a PUT still gets a 401 that we can
  answer (first challenge, or a stale nonce), the upload fails with `Error::Io(Interrupted)`: retryable and not needing a new
  connection, so the engine sends it again on the same connection, now with credentials. A server that allows anonymous
  PROPFIND but wants a login for PUT is handled this way at the cost of one retry.
- `AuthKind::Ask`: the prompter is asked once, at the first 401, and the answer is kept for the connection.
  `AuthKind::Anonymous` or an empty user never sends credentials. Rejected credentials give `Error::Auth`.
- Basic over plain HTTP works but logs a status line saying the password is sent unencrypted.
- The `Authorization` header is marked sensitive and never logged; the log has method, decoded path, Depth and status,
  e.g. `PROPFIND /dav/t (Depth: 1)` then `207 Multi-Status`. Tests check that the password never appears in the log.

## 4. TLS and the certificate prompt

`connect` builds one `PromptingVerifier` per backend (keyed by host and port of the endpoint) and one client from it.
If the probe fails with a connection error and the verifier holds a rejected certificate, `tls::ask_about_rejected_cert`
asks the prompter; on accept the probe is repeated (the trust store now holds the fingerprint, so the new handshake passes),
on reject `connect` returns `CertRejected`. AcceptOnce is remembered for the session in the shared `TrustStore`, so the
engine's transfer connections do not ask again; AcceptAlways is written to `trusted_certs.json`.

## 5. Operations

| Operation | Requests | Notes |
|---|---|---|
| `list` | PROPFIND Depth 1 (collection URL) | explicit props: `resourcetype`, `getcontentlength`, `getlastmodified`, `getetag`, `oc:checksums`; a 400 or 422 switches the connection to `allprop`; props are taken only from 2xx propstats; a response with only a non-2xx status is skipped; collection = `resourcetype/collection`, else `iscollection` (IIS), else a trailing slash on the href; listing a file is an error |
| `stat` | PROPFIND Depth 0 | name = last segment of the requested path |
| `download` | GET with `Range: bytes=N-` when N > 0 | 206: `Content-Range` must start at N; 200 with N > 0: the server ignored Range, so the first N bytes are read and dropped (logged) and the rest is written, which is correct but re-transfers the prefix; 416: done if the remote size equals N, else an error naming both sizes |
| `upload` | PUT with `Content-Length`, body streamed | the `AsyncRead` is read in 256 KiB chunks into a 4-chunk channel that feeds `reqwest::Body::wrap_stream`, so memory stays flat; a source that ends early aborts the request with `UnexpectedEof`; `offset > 0` is `Unsupported` |
| `mkdir` | MKCOL (collection URL) | 405 is `AlreadyExists`, 409 is `NotFound` (parent missing). rclone answers 201 for an existing directory, so there `mkdir` is idempotent |
| `rename` | PROPFIND Depth 0, then MOVE with `Destination` (absolute URL) and `Overwrite: F` | the PROPFIND decides whether both URLs get a trailing slash; 412 is `AlreadyExists(to)`; a 207 answer is checked member by member |
| `remove_file` | PROPFIND Depth 0, then DELETE | DELETE on a collection is recursive by RFC 4918, so `remove_file` first makes sure the target is not a directory. Files seen in the last listing of the same directory within 30 s skip the PROPFIND (this keeps `remove_recursive` at one request per file); our own MKCOL, MOVE and DELETE update that list. Another client replacing a just-listed file with a directory inside those 30 s is the remaining risk |
| `remove_dir` | PROPFIND Depth 1, then DELETE (collection URL) | refuses a non-empty collection (`Other("directory not empty")`) and the server root; there is a window between the check and the DELETE |
| `set_mtime` | PROPPATCH, then PROPFIND Depth 0 to verify | see section 7 |
| `checksum` | PROPFIND Depth 0 and/or HEAD | see section 6 |
| `chmod` | none | `Unsupported` (trait default) |

`caps()`: `chmod` false, `resume_download` true, `resume_upload` false, `rename_dirs` true, `empty_dirs` true,
`set_mtime` true until the server has shown it cannot, `checksum` = the strongest kind the server has shown so far.

## 6. Checksums

Only explicit sources are used:
- the ownCloud/Nextcloud property `{http://owncloud.org/ns}checksums` (`<oc:checksum>SHA1:… MD5:… ADLER32:…</oc:checksum>`;
  Nextcloud puts several in one element, rclone one per element), requested in every PROPFIND;
- RFC 9530 `Repr-Digest` (asked for with `Want-Repr-Digest: sha-256=10, sha=3, md5=1` on GET, HEAD and PUT);
- the legacy RFC 3230 `Digest` header (base64, or hex when the length fits; asked for with `Want-Digest`);
- the `OC-Checksum` header that Nextcloud sends on GET.

Kinds understood: SHA-256, SHA-1, MD5 (ADLER32 and others are ignored); the strongest available is returned.
`Repr-Digest` describes the whole representation even on a 206, and `Accept-Encoding: identity` keeps it about the plain bytes.

`caps().checksum` is dynamic: `None` until the connection has seen a checksum (a property in any listing or stat, or a
digest header on GET/HEAD/PUT), then that kind. The engine checks size first with `stat`, which requests `oc:checksums`,
so on a server that has checksums the gate opens before the engine asks. `checksum()` asks PROPFIND when properties were
seen (or nothing was), and HEAD when headers were seen.

ETags are never used as hashes. rclone `serve webdav --etag-hash MD5` makes the ETag an MD5, but Nextcloud's ETags are
also 32 hex digits and are not content hashes, and Apache's are `inode-size-mtime`; there is no way to tell them apart,
and a wrong "hash" would fail good transfers. rclone with `--etag-hash` also publishes the same hash as `oc:checksums`
(its `DeadProps` in `cmd/serve/webdav/webdav.go`), so nothing is lost: the tests read MD5, SHA1 and SHA256 that way.

## 7. Modification times

The trait sets the time after the upload, so methods that need the time at upload (`X-OC-Mtime` on PUT, understood by
Nextcloud, ownCloud, rclone and wsgidav with `honor_mtime_header`) cannot be used. `set_mtime` tries, in order:
1. PROPPATCH `{DAV:}lastmodified` = Unix seconds: Nextcloud and ownCloud (`FilesPlugin::LASTMODIFIED_PROPERTYNAME`, `touch`), rclone;
2. PROPPATCH `{DAV:}getlastmodified` = RFC 1123 date: wsgidav with `mutable_live_props`;
3. PROPPATCH `{urn:schemas-microsoft-com:}Win32LastModifiedTime`: IIS, wsgidav with `emulate_win32_lastmod`.

A PROPPATCH counts only when every propstat is 2xx and a PROPFIND afterwards shows exactly the new time; a server that
stores unknown properties as dead properties (for example `Win32LastModifiedTime` where Win32 emulation is off) answers
200 without changing anything, and rclone answers 200 to every PROPPATCH, which the check catches. The first method that works is kept for the connection; if none works, the connection remembers it,
`caps().set_mtime` turns false and later calls return `Unsupported` at once (the engine ignores that). On such a server
the first file of each connection may carry a leftover dead property from the probe.

rclone quirk, measured with v1.75.0: with the default `--vfs-cache-mode off`, a PROPPATCH of `lastmodified` arrives while
rclone holds the file open for the PROPPATCH, so the VFS only records a pending time; WebDAV reports the new time, but the
file on disk keeps the upload time (and the VFS forgets after its cache time). With `--vfs-cache-mode writes` the time
reaches the disk. Both cases are tests (`rclone_set_mtime_reported_back`, `rclone_set_mtime_reaches_disk_with_write_cache`).

Suggested core addition for later: an optional mtime hint for `upload` (for example a default no-op
`Backend::set_upload_mtime(path, mtime)` called before `upload`), so this backend can send `X-OC-Mtime` in the PUT itself.

## 8. Why uploads do not resume

Checked against real servers with curl (Linux, 22.12.2026) and against source code:
- sabre/dav has an opt-in PartialUpdate plugin (`PATCH`, `Content-Type: application/x-sabredav-partialupdate`,
  `X-Update-Range: bytes=N-M` or `append`), implemented by its own `FSExt\File`. Nextcloud does not load it
  (GitHub code search finds no `PartialUpdate` in nextcloud/server); Nextcloud's resumable path is its own chunked upload
  (MKCOL under `/uploads/<user>/<id>`, PUT chunks, MOVE `.file`), which is Nextcloud-only.
- rclone serve webdav: `PATCH` with `X-Update-Range` gives 400. A `PUT` with `Content-Range: bytes 10-12/13` gives 201
  and replaces the whole file with the three bytes, so "PUT with Content-Range" would destroy data there.
- wsgidav 4.4.1: `PATCH` gives 405, `PUT` with `Content-Range` gives 400.
- Apache httpd 2.4 mod_dav (source, `modules/dav/main/mod_dav.c`, `dav_method_put`): a valid `Content-Range` on PUT
  switches to `DAV_MODE_WRITE_SEEKABLE`, so Apache with mod_dav_fs does accept a partial PUT. RFC 9110 calls partial PUT
  non-standard, and the same request truncates the file on rclone, so a client cannot send it without knowing the server.
There is no standard, widely available way, so `resume_upload` is false and the engine restarts uploads from 0.
A safe later option: probe once per connection on a scratch file (PUT 1 byte, PUT `Content-Range: bytes 1-1/2`, check the
size is 2, DELETE) and enable partial PUT only where it passed.

## 9. Status mapping

| HTTP | `wherry_core::Error` |
|---|---|
| 401 after our credentials | `Auth` |
| 403 | `PermissionDenied` |
| 404, 410 | `NotFound` |
| 405 on MKCOL | `AlreadyExists`; other methods `Unsupported` |
| 409 on MKCOL, PUT, MOVE, COPY | `NotFound("parent directory of …")`; otherwise `NotFound` |
| 412 on MOVE, COPY | `AlreadyExists(destination)` |
| 408 | `Timeout` |
| 423 | `Connection("… locked on the server (423)")`, retried: a server can still hold its own short lock from a PUT whose connection just broke (rclone takes one per PUT), and the next attempt finds it gone |
| 429 | `Connection` (retryable) |
| 501 | `Unsupported` |
| 507 | `Other("insufficient storage")`, not retryable |
| other 5xx | `Connection` (retryable, new connection) |
| other 4xx | `Other` |
| transport errors | `Connection`; reqwest timeouts and our own timers `Timeout` |

A 207 answer to DELETE or MOVE is read member by member and the first failing member is reported with its own path.

## 10. Test servers and tests

`scripts/test-env/dav.sh` (idempotent; macOS arm64 and Linux x86_64) links a system `rclone` into `.test-env/bin`
or downloads the official v1.75.0 zip from downloads.rclone.org (extracted with the venv's Python), and installs
`wsgidav==4.4.1` and cheroot into the venv. `wherry_testkit::webdav` starts:
- `rclone(RcloneOpts { tls, etag_hash, base_url, extra_args })`: `rclone serve webdav` with Basic auth, optionally HTTPS
  with a fresh self-signed certificate (rcgen with ring, SAN 127.0.0.1 and localhost; `cert_der` is exposed for
  fingerprint tests), `--etag-hash`, `--baseurl`;
- `wsgidav(DavAuth::Digest | DavAuth::Basic)`: `crates/wherry-testkit/servers/wsgidav_server.py`, share `/dav`,
  Digest (MD5, qop=auth, uri checked against the request target) or Basic, `mutable_live_props` for getlastmodified.
Both listen on 127.0.0.1 on a free port and are stopped by PID when dropped. A server counts as started only when its
own log says it listens on that port; on "address already in use" (a free-port race between parallel tests) it is
started again on another port, up to 4 times; otherwise the test fails with the log and what to run.

Tests (`cargo test -p wherry-dav`):
- unit (22): challenge parsing, Digest against the RFC 7616 MD5 and SHA-256 example (responses `8ca523f5…` and
  `753927fa…`), the RFC 2617 example, RFC 7616 `userhash` with SHA-512-256, MD5-sess; multistatus samples in the styles of
  Apache mod_dav, nginx, Nextcloud, rclone and IIS, relative and proxy-rewritten hrefs, hostile names; dates; checksum
  headers; URL encoding and decoding; status mapping.
- `tests/rclone.rs` (12), `tests/tls.rs` (5), `tests/wsgidav.rs` (7): the shared `conformance` run (mkdir, upload,
  stat, list, download, ranged download, overwrite, empty file, eleven names with spaces, Unicode, `%`, a literal `%41`,
  `#`, `+`, `&`, `=`, `;`, `,`, `'`, `()`, `~`, `@`, `$`, `?`, a directory with such a name, rename of files and
  directories, MOVE onto an existing name, remove_file on a directory refused, rmdir of a non-empty directory refused,
  error kinds for missing paths, `remove_recursive`) against rclone, rclone behind `--baseurl`, rclone over HTTPS,
  wsgidav Digest and wsgidav Basic; resume after a connection cut by the test kit's `FaultProxy`; a 128 MiB file
  compared by SHA-256 on the server's disk and after download; Basic, Digest, wrong password, unknown user, Ask, anonymous;
  certificate AcceptOnce (asked once per session, fingerprint equals the generated certificate), Reject, a trusted
  fingerprint (no prompt), AcceptAlways persisted; checksums from rclone `--etag-hash` MD5, SHA1 and SHA256, none from
  plain rclone and wsgidav.
- `tests/mock.rs` (9), an in-process HTTP/1.1 server for what real servers do not offer: a server that ignores Range,
  Digest SHA-256 checked independently in the test (uri, nonce count, response), stale nonces, a PUT-only challenge,
  `Repr-Digest` with an MD5-looking ETag that must not be used, the status mapping on the wire, a PROPPATCH that is
  accepted but has no effect, a non-WebDAV server, the allprop fallback, connection refused.

Measured on a shared AMD EPYC 7B13 Linux machine (loopback, rclone v1.75.0, debug build of this crate with dependencies at opt-level 2),
`rclone_large_file_sha256 -- --nocapture`, three runs: 128 MiB upload 0.43 to 0.47 s (275 to 296 MiB/s),
download 0.22 to 0.23 s (559 to 571 MiB/s). The same test on the Mac (Apple silicon, load about 14, rclone v1.75.0 from
Homebrew): upload 0.40 s (324 MiB/s), download 0.19 s (672 MiB/s). Wall time between `upload()` call and return, and
between `download()` call and return; the SHA-256 checks are outside the timed part.

## 11. Limits

- A download resumed after the remote file changed appends the new tail to the old prefix (no `If-Range`, since the
  backend has no ETag from the earlier attempt); size and checksum verification in the engine catch most of these.
- Names that contain `/` on the server (encoded as `%2F`) are skipped.
- No LOCK/UNLOCK, no quota display, no server-side COPY.
- Listings are read whole (capped at 512 MiB of XML); a directory with hundreds of thousands of entries costs memory
  proportional to its XML.
