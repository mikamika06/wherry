# wherry-ftp: design notes

FTP, explicit FTPS (AUTH TLS) and implicit FTPS for Wherry, written directly on tokio and
tokio-rustls (ring provider). Entry point: `wherry_ftp::connect(site, ctx)`, which returns a
`Box<dyn Backend>`.

## Why hand-written FTP instead of suppaftp

suppaftp 13 (`tokio-rustls-ring`) was the obvious library to use. I read suppaftp 13.1.0 and chose to write the protocol layer myself,
because five requirements could not be met through its public API:

1. Logging. Wherry shows every command and response in `ctx.log` with the right source and
   with PASS masked. suppaftp sends commands internally and only reports them through the `log`
   crate at trace level, with the password in clear. There is no hook to route them to `ctx.log`.
2. Data TLS ordering. suppaftp starts the TLS handshake on the data connection only after it has
   read the 150 reply. Servers that start the handshake before sending 150 (and wait for it)
   deadlock with that order. Here the TCP connect or accept and the TLS handshake run in a spawned
   task while the control channel sends the command and reads 1xx, so either order works.
3. TLS session reuse. suppaftp keeps one rustls connector with the default session cache. With
   TLS 1.3 every resumption uses up one ticket, and new tickets only arrive when the client reads
   from the connection. Uploads never read, so after a few uploads the cache is empty, the next
   data connection does a full handshake and vsftpd answers `522 SSL connection failed: session
   reuse required`. Fixing this needs control over the data stream after the upload (see below).
4. EPSV then PASV fallback, and the PASV address rule. suppaftp has either EPSV or PASV per
   call and an all-or-nothing NAT workaround; Wherry wants EPSV first, PASV when EPSV is
   refused or its data connection fails, and the control peer address when PASV gives a
   different address.
5. Error mapping. The engine relies on precise `wherry_core::Error` variants. suppaftp reports
   most failures as a generic status error; mapping again from its strings would be fragile.

The protocol is small enough that a direct implementation (about 1000 lines plus parsers) was less
risk than wrapping suppaftp and patching around it. It also removes a dependency tree.

## Module map

- `lib.rs`: `connect`, connection setup, `FtpBackend` and the `Backend` implementation, data
  connections, transfers.
- `control.rs`: control channel. Sends commands (logged, PASS masked), reads replies line by
  line with a per-line timeout, max line 64 KiB, max 100 000 lines per reply.
- `reply.rs`: multi-line reply assembly (RFC 959: `123-` opens, `123 ` closes, inner lines may
  start with anything, including other codes), UTF-8 with Latin-1 fallback.
- `feat.rs`: FEAT parsing (AUTH TLS, UTF8, MLST facts with `*`, SIZE, MDTM, MFMT, REST STREAM,
  EPSV, EPRT, HASH with the current algorithm, XSHA256, XSHA1, XMD5) and the `OPTS MLST` line.
- `listing.rs`: MLSD/MLST fact parsing, LIST parsing (Unix and DOS/IIS).
- `time.rs`: civil date arithmetic, `YYYYMMDDHHMMSS[.sss]` parsing and formatting (no chrono).
- `errors.rs`: reply code to `Error` mapping and path argument checks.
- `secure.rs`: rustls client configuration per connection, handshake, resumption check.
- `stream.rs`: plain or TLS stream behind one type.

## Connection setup

1. TCP connect with `ctx.timeout`, `TCP_NODELAY`.
2. `Ftps`: TLS handshake right away (implicit TLS, default port 990 via `Site::effective_port`).
3. Welcome: `120` is skipped, `220` expected.
4. `Ftp` and `Ftpes`: send `AUTH TLS` right after the welcome, like FileZilla.
   - `234`: TLS handshake on the control connection.
   - `Ftpes` and anything but 234: `Error::Unsupported`.
   - `Ftp` and 421: `Error::Connection`. Any other refusal: continue in plain text and log
     `Warning: insecure server, it does not support FTP over TLS. Continuing without encryption.`
   - The first version sent AUTH TLS only when FEAT offered it; then I tested
     against Ubuntu 24.04's vsftpd 3.0.5: its FEAT lists `AUTH TLS` only when the old `ssl_tlsv1`
     option is on, which Ubuntu turns off, so FEAT says nothing about TLS although AUTH TLS works
     with TLS 1.2 and 1.3. FileZilla does not look at FEAT for this either: it sends AUTH TLS and
     falls back on refusal. Sending AUTH TLS always matches "like FileZilla's default" and works
     with that server; the test server can hide AUTH from FEAT (`advertise_auth: false`) to
     keep this covered.
5. Login: `USER`, then `PASS` on 331. 230 right after USER is accepted. 332 (ACCT) is reported
   as `Unsupported`. Anonymous (or empty user) logs in as `anonymous` / `anonymous@`. `Ask` asks
   `ctx.prompter.secret` and returns `Error::Cancelled` when the user cancels. Line breaks in user
   or password are refused before anything is sent. 530 and other 5xx: `Error::Auth`; 421:
   `Error::Connection`; other 4xx: `Error::Protocol`.
6. `FEAT` (after login, because some servers only list everything then).
7. `OPTS UTF8 ON` when FEAT lists UTF8.
8. `OPTS MLST type;size;modify;perm;unix.mode;...` when the server supports facts we want that are
   not enabled by default (pyftpdlib lists `unix.mode` without `*`).
9. When the control connection is TLS: `PBSZ 0`, `PROT P`. `Ftpes`/`Ftps` fail with
   `Unsupported` if PROT P is refused; `Ftp` continues with a warning (data in clear).
10. `TYPE I`, then `PWD` for `home()` (quoted path with `""` escapes; non-absolute answers give
    `/`).

## Certificates

`TlsSetup` builds a rustls `ClientConfig` with `wherry_core::tls::client_config_builder` and the
`PromptingVerifier` for host and port. When the handshake fails, `connect` calls
`tls::ask_about_rejected_cert`; if the user accepts (once or always), it connects again from the
start with a fresh configuration (at most twice). Reject gives `Error::CertRejected`. A
certificate trusted earlier in the `TrustStore` is accepted by the verifier without a prompt. The
same verifier instance checks the data connections, so an AcceptOnce answer covers the whole
session.

## TLS session reuse on data connections

vsftpd (`require_ssl_reuse=YES`, the default) and FileZilla Server refuse a data connection whose
TLS session is not a resumption of the control connection's session. How rustls 0.23.49 behaves:

- TLS 1.2: the session (ID or ticket) is stored once and can be resumed any number of times.
- TLS 1.3: tickets are single use. Each resumption takes one ticket out of the cache. The server
  sends new tickets after each handshake (OpenSSL's default is two), but they are post-handshake
  messages that rustls only processes when the application reads from that connection.

What the client does:

- One `ClientConfig` with its own in-memory session cache (16 entries) per backend, shared by the
  control connection and all its data connections. Tickets from other connections to the same
  server never mix in, so a data connection always resumes this control connection's session.
  A reconnect (`for_new_session`) gets a new cache.
- The control connection reads replies, so it collects its tickets.
- Downloads and listings read the data connection to the end, so they collect the new tickets.
- Uploads only write. After the last byte the client sends close_notify, shuts down the write
  side and then reads the data connection until the server closes it (at most 5 s). That read
  processes the new tickets. Checked by switching this step off: the 3rd upload in a row
  (`/u2` in `many_uploads_keep_resuming_tls_session`) did a full handshake and the strict test
  server refused it with `522 SSL connection failed: session reuse required`.
- Every data handshake checks `handshake_kind() == Resumed`; if not, the client logs
  `The data connection did not resume the TLS session of the control connection`.

Verification: the test server prints `data-tls reused=0|1` for each data connection and, with
`require_tls_reuse` (on by default for TLS servers), refuses non-resumed data connections with
522 just like vsftpd. The TLS suite tests, the upgrade test, the concurrency test and the
many-uploads test check that no data connection was fresh. The test
`many_uploads_keep_resuming_tls_session` runs 15 uploads in a row with TLS 1.3 passive, TLS 1.3
active and TLS 1.2, then downloads and listings. Against vsftpd 3.0.5 (below), 40 uploads in a row
followed by 40 downloads all resumed, with TLS 1.3 and TLS 1.2.

## Data connections

- Passive: `EPSV` first; the port is used with the control peer address. If EPSV is refused (5xx),
  its reply cannot be read, or connecting to it fails, the client switches to `PASV` for the rest
  of the session. If the PASV address differs from the control peer address (unroutable private
  address behind NAT, 0.0.0.0, anything else), the peer address is used and a status line says so.
- Active: listen on the control connection's local address, port 0. IPv4: `PORT` (then `EPRT |1|`
  if PORT is not understood); IPv6: `EPRT |2|`. Only a connection from the server's IP is accepted.
- The TCP connect or accept and the TLS handshake run in a spawned task (`Pending`, aborted on
  drop) while the control channel sends `REST` (if any) and the command and reads the 1xx reply.
  A refusal (4xx/5xx instead of 1xx) aborts the task and is mapped to an error. This handles both
  servers that expect the handshake before they send 150 and servers that start it after.
- End of transfer: for downloads, EOF on the data connection, then the final reply on the control
  connection. A TLS data connection closed without close_notify is treated as EOF; a truncated
  transfer is still detected through the final reply (426/451 instead of 226).
- Errors in the middle of a transfer: the data connection is dropped and the client waits for the
  final reply on the control connection (at most 10 s). If none comes, the backend is marked
  broken.

## Listing and stat

- `list(path)`: `CWD path`, then `MLSD` (if FEAT has MLST) or `LIST`, both without argument. Going
  through CWD avoids servers that treat the LIST argument as options or a glob, and names with
  spaces or a leading `-`. If MLSD is answered with 500/502/504, the session switches to LIST.
  `450`/`550` with "no files" is an empty directory.
- MLSD facts: `type` (file, dir; cdir/pdir skipped; `OS.unix=slink:target` and `OS.unix=symlink`
  are links), `size`/`sizd`, `modify` (UTC, fractions ignored), `unix.mode` (octal, with or
  without `0o` prefix as pyftpdlib writes it), `unix.owner`/`unix.uid`, `unix.group`/`unix.gid`.
  `perm` is parsed only to tolerate it; Wherry's `Entry` has no field for it.
- LIST, Unix style: type and permission bits (including s/S/t/T), links count optional,
  owner/group optional, size, date in `Mon DD HH:MM`, `Mon DD YYYY`, `DD Mon ...` or ISO
  `YYYY-MM-DD HH:MM[:SS]` forms, name after exactly one space (so names keep leading and repeated
  spaces), `name -> target` for links, device files with `major, minor`. `.` and `..` skipped.
  For `Mon DD HH:MM` the year is the most recent one in which that date is valid and not more
  than two days in the future (handles Feb 29 and clock skew).
- LIST, DOS/IIS style: `MM-DD-YY`, `MM-DD-YYYY`, `YYYY-MM-DD` (also with `/`), 12 h with AM/PM
  (glued or separate) or 24 h, `<DIR>`, `<JUNCTION>`/`<SYMLINKD>` with `[target]`, sizes with
  thousands separators.
- LIST times are taken as UTC. pyftpdlib lists UTC; many servers list local time, and FTP gives
  no way to know the server's zone, so LIST times can be off by the zone offset. MLSD is UTC by
  RFC 3659.
- Symlinks: after a listing, every link (from LIST, or a link without a resolved type) gets a
  `CWD` to its full path. Success means a directory, otherwise it is a file and `SIZE` fills the
  size. The server's working directory is left wherever the probe put it; every command uses an
  absolute path, so it does not matter.
- `stat(path)`: `MLST path` when FEAT has MLST (the fact line is inside the 250 reply). Otherwise
  list the parent and pick the entry (`/` is a directory). Not found is `Error::NotFound`.
- Names from the server that are not valid UTF-8 are decoded as Latin-1 so that the listing still
  shows them. Commands are always sent as UTF-8, so such entries can be seen but not opened,
  renamed or deleted. FileZilla has a per-site charset setting for this; Wherry's `Site` has no
  such field yet.

## Other operations

- Download from an offset: `REST n` then `RETR`. Upload at offset 0: `STOR`.
- Upload from an offset: first `SIZE` (or `stat`); the remote size must equal the offset, else
  `Error::Other` (the engine then starts over). Then `APPE`; if APPE is not understood
  (500/502/504) the session switches to `REST n` + `STOR`.
- `mkdir`: `MKD`. Servers say "already exists" in many ways or not at all, so on a 550 that does
  not already map to `AlreadyExists` the client checks with `stat`; if the path exists the error
  becomes `AlreadyExists`.
- `rename`: `RNFR` (350 expected), `RNTO`. `remove_file`: `DELE`. `remove_dir`: `RMD`.
- `chmod`: `SITE CHMOD mmm path`; caps report chmod as available because FEAT does not list SITE
  commands. A refusal comes back as an error (vsftpd anonymous: 550, `PermissionDenied`).
- `set_mtime`: `MFMT YYYYMMDDHHMMSS path` when FEAT lists MFMT.
- `checksum`: `HASH` when FEAT lists it, choosing SHA-256, then SHA-1, then MD5 among the listed
  algorithms (`OPTS HASH` once when the current one differs); otherwise `XSHA256`, `XSHA1`,
  `XMD5` if listed; otherwise `None`. The reply wait is 15 times the timeout because servers hash
  the whole file before answering. The hex digest is taken as the first token of the right length.
- `close`: `QUIT` (if the connection is still usable) and shutdown.
- `caps()`: `resume_download`/`resume_upload` from `REST STREAM` (assumed on if FEAT failed),
  `set_mtime` from MFMT, `checksum` from HASH/X commands, `chmod`, `rename_dirs` and `empty_dirs`
  always on.

## Error mapping

| Reply | Error |
|---|---|
| 421, 425, 426, 522 | `Connection` |
| 430, 530, 532 | `Auth` |
| 452, 552 | `Other` (storage full or quota) |
| other 4xx, 503 | `Protocol` |
| 500, 502, 504 | `Unsupported` |
| 534, 553 | `PermissionDenied` |
| 550 | by text: "no such", "not found", "not exist"... `NotFound`; "not empty", "not a directory", "is a directory"... `Other`; "exist" `AlreadyExists`; "permission", "denied", "not allowed", "access"... `PermissionDenied`; anything else `NotFound` |
| socket errors, EOF | `Connection` |
| no reply or no data within `ctx.timeout` | `Timeout` |

`Connection`, `Timeout`, `Protocol` and `Cancelled` mark the backend as broken (the engine opens a
new connection, as `needs_new_connection()` says). A future that is dropped in the middle of an
operation (cancelled transfer) leaves the control channel in an unknown state: the next call sees
the in-flight flag and returns `Connection` without touching the socket.

Paths with CR, LF or NUL are refused before anything is sent (command injection).

## Timeouts and logging

- `ctx.timeout` applies to TCP connect, each TLS handshake, each reply line, each data read or
  write, accept in active mode, and closing the data connection.
- Commands are logged as `command`, reply lines as `response`, decisions (TLS, warnings, PASV
  address replacement, fallbacks) as `status`, all with `ctx.source`. `PASS` is logged as
  `PASS ********` (tested).

## Test server (`crates/wherry-testkit/servers/ftpd.py`, `src/ftpd.rs`)

pyftpdlib 2.2 with pyOpenSSL; `scripts/test-env/ftp.sh` installs pyftpdlib, pyOpenSSL and
cryptography into the venv. Flags: port, root, user/password, anonymous, TLS none/explicit/implicit,
cert/key (an EC P-256 self-signed certificate with SAN localhost and 127.0.0.1 is generated per
server; its DER goes to `--cert-der` so the Rust side can compute the fingerprint), TLS 1.2 only,
require reuse, passive port range, masquerade address, no MLST, no EPSV, HASH or X commands, hide
AUTH from FEAT, debug logging.

- Implicit TLS: a handler subclass secures the socket right after accept and sends the banner only
  once the handshake is done; `AUTH` gets 503.
- `require_reuse`: the data handler checks `SSL_session_reused` and answers 522 and closes, like
  vsftpd. Python's ftplib does not reuse sessions, so ftplib itself fails against this server;
  that is expected.
- HASH: `HASH SHA-256;SHA-1*;MD5` in FEAT, `OPTS HASH`, reply `213 ALGO 0-end hex path`; X
  commands reply `250 hex`.

pyftpdlib quirks met along the way:

- MLSD follows symlinks (stat, not lstat), so MLSD never shows links; LIST does. The symlink tests
  run with MLST off.
- `unix.mode` is written as `0o644`.
- A wrong password is answered after 3 s.
- A real bug: in active mode `ActiveDTP` hands its socket to the data handler but later, when the
  next PORT closes the old connector, `close()` unregisters that file descriptor number from the
  event loop. By then the number can belong to another session's data connection, which then
  never gets events and stalls until the timeout. It showed up as random 20 s timeouts with 4
  concurrent sessions. `DetachingActiveDTP` forgets the socket before closing once it was handed
  over.

Ports: `Ftpd` does not use `env::free_port()`. With many servers and data connections at once,
a port returned by `free_port()` (an ephemeral port that was free a moment ago) was sometimes
taken by a passive listener or a client's active listener before Python bound it; the server then
failed while `ServerProcess` saw "something listening" and the test talked to the wrong socket.
Control ports now come from 20000–24999 (probed with a bind, then a rotating counter) and
passive ports from 25000–31999, both below the ephemeral ranges of Linux (32768–60999) and macOS
(49152–65535). `Ftpd::start` also waits for the server's own `listening on 127.0.0.1:PORT` line and
starts again (up to 8 times) on a traceback. After these two changes the full suite passed 10 runs
in a row on Linux.

## Interop check against vsftpd 3.0.5

Not part of the automated suite (it needs vsftpd, which the Mac does not have); run once on
Linux with `examples/interop.rs`, which connects to a site described by environment variables
(`FTP_PROTOCOL`, `FTP_MODE`, `FTP_HOST`, `FTP_PORT`, `FTP_USER`, `FTP_PASS`, `FTP_DIR`,
`FTP_ROUNDS`, `FTP_BIG_MIB`, `FTP_VERBOSE`) and runs: mkdir (twice, expecting AlreadyExists),
N uploads in a row, N downloads with content check and stat, listing count, optional big file
timing, 16 MiB upload resume (APPE) and download resume (REST) with content check, checksum if
offered, chmod, MFMT if offered, rename, deletes, rmdir, QUIT.

Setup: `apt-get download vsftpd` and `dpkg -x` into a scratch folder (nothing installed on the
system), run as `nobody` through `setpriv` with `run_as_launching_user=YES` on 127.0.0.1,
anonymous with write access, `ssl_enable=YES`, `allow_anon_ssl=YES`, `force_anon_logins_ssl=YES`,
`force_anon_data_ssl=YES`, `require_ssl_reuse=YES`, plus `implicit_ssl=YES` for implicit and
`ssl_tlsv13=NO` for a TLS 1.2 instance.

Results (all `RESULT ok`, 0 data connections without reuse):
- explicit TLS 1.3, passive and active; implicit TLS 1.3, passive and active; explicit TLS 1.2,
  passive and active; `Ftp` site upgrading to TLS although FEAT does not list AUTH TLS.
- vsftpd's default `ssl_ciphers` is `DES-CBC3-SHA`, which rustls does not offer. With TLS 1.3 this
  does not matter (separate cipher suites); a TLS 1.2-only vsftpd with the default list fails the
  handshake (`HandshakeFailure`, reported as `Error::Connection`). With `ssl_ciphers=HIGH` it works.
  FileZilla users hit the same thing with GnuTLS; it is a server setting.
- Anonymous `SITE CHMOD` is refused with 550 and comes back as `PermissionDenied`.

## Measurements

All on loopback, so they measure the client plus the server, not a network.

- 64 MiB file, from a temp file to the server and back to a temp file, inside the integration
  tests (`big_file_roundtrip`, timed with `Instant` around `upload` and `download`), a shared
  AMD EPYC 7B13 Linux machine, release build, 5 runs, single test thread, pyftpdlib server:
  plain 900–1360 MiB/s up, 2200–3800 MiB/s down; TLS (explicit or implicit, passive or active)
  290–480 MiB/s up, 320–535 MiB/s down. The TLS numbers are the single-threaded Python server
  (pyOpenSSL); debug and release builds of the client give the same numbers.
  Same test on the Mac (Apple Silicon, debug build, 2 runs, single test thread, load about 4):
  plain 3800–3950 MiB/s up, 5000–6500 MiB/s down; TLS 650–1110 MiB/s up, 1280–1390 MiB/s down.
- 512 MiB in memory against vsftpd 3.0.5 (C, OpenSSL), `examples/interop` release build,
  TLS 1.3 AES-256-GCM, 3 runs each: explicit passive 917–925 MiB/s up, 744–1000 MiB/s down;
  explicit active 791–879 up, 902–959 down; implicit passive 920–943 up, 903–921 down;
  TLS 1.2 explicit passive 930–949 up, 970–978 down.
- Small files with a fresh TLS-resumed data connection each (EPSV, connect, resumed handshake,
  transfer, final reply), vsftpd, debug build: 40 uploads of about 200 KB in a row in 0.17 s
  (about 4 ms per file), then 40 downloads plus 40 stats (vsftpd has no MLST, so each stat lists
  the parent directory) in 0.22 s.
- The whole integration suite (24 tests, run in parallel) takes about 3.3 s on Linux and 4.7 s
  on the Mac with 4 test threads; 3 s of it is pyftpdlib's delay after a wrong password.

## Not done or weaker

- Only pyftpdlib (automated) and vsftpd (manual, once) were tested. FileZilla Server, ProFTPD,
  Pure-FTPd and IIS were not; DOS/IIS listings are covered by unit tests only.
- IPv6: EPSV and EPRT `|2|` are implemented, PASV parsing is IPv4 only; the test server listens
  on 127.0.0.1 only, so IPv6 is untested.
- The PASV address is replaced by the control peer address whenever they differ. A server that deliberately points data connections to another host will not work.
- LIST times assumed UTC; non-UTF-8 names visible but not usable (see above).
- No NOOP keepalive, no proxy support, no FXP, no `MODE Z`, no client certificates, no CCC.
- Any 4xx reply on a command maps to `Protocol`, which makes the engine reconnect; that is safe
  but costs a reconnect for transient replies such as 450 on a busy file.
