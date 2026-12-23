# wherry-sftp

SFTP backend for Wherry. `wherry_sftp::connect(site, ctx)` opens an SSH connection, checks the host key, authenticates, starts the `sftp` subsystem and returns a `Box<dyn Backend>`.

## Crate choice

russh 0.66 for SSH and russh-sftp 4 for the SFTP packet layer, both pure Rust.

- Alternatives looked at: `ssh2` and `async-ssh2-lite` wrap libssh2 (C, and OpenSSL or mbedTLS for crypto), which breaks the "no OpenSSL" rule and complicates Windows builds. The `openssh` crate drives the system `ssh` binary, so it depends on what is installed and has no Windows support. `thrussh` is the abandoned ancestor of russh. russh is the only maintained pure-Rust SSH client with agent support, rsa-sha2, ed25519, ecdsa, curve25519 and ML-KEM kex, AES-GCM and chacha20-poly1305.
- russh is used with `default-features = false` and `ring`, plus `cipher-aes-ctr`, `cipher-aes-gcm`, `kex-dh`, `kex-ecdh`, `kex-mlkem`, `key-ecdsa`, `key-rsa`, `key-encryption`, `hash-sha1`. curve25519 kex and chacha20-poly1305 come with ring. `cargo tree -p wherry-sftp -i aws-lc-rs`, `-i aws-lc-sys` and `-i openssl-sys` all find nothing. `cargo check` and `cargo clippy` pass for `x86_64-pc-windows-gnu`.
- From russh-sftp only `RawSftpSession` is used: it gives one future per request, so reads and writes can be pipelined by Wherry itself. The high-level `SftpSession`/`File` API was not used because its `File` reads and writes one request at a time.
- `hash-sha1` is needed for `diffie-hellman-group14-sha1` and the `ssh-rsa` (SHA-1) signature fallback on old servers; `ring` HMAC-SHA1 is also used to match hashed known_hosts entries.

## Connection

- TCP connect with `TCP_NODELAY`, then `russh::client::connect_stream`. Client id `SSH-2.0-Wherry_<version>`.
- Channel window 16 MiB, maximum packet 65535 (russh warns above that), channel buffer 1024 messages, keepalive every 20 s, disconnect after 3 unanswered.
- Ciphers in order: aes128-gcm, aes256-gcm, chacha20-poly1305, aes128/192/256-ctr. AES-GCM goes first because AES-NI and ARMv8 AES make it the fastest cipher on both test machines: OpenSSH `sftp` itself runs 1.3-2.2x faster with `-c aes128-gcm@openssh.com` than with its default chacha20-poly1305 (see measurements).
- Host key algorithms: russh defaults, but the key types already present in known_hosts for this host move to the front, so a host with a saved ed25519 key is not asked for its ecdsa key (which would look like an unknown host). Any RSA entry pulls all rsa-sha2 variants forward.
- `ctx.timeout` (20 s when unset) bounds TCP connect, key exchange, authentication and opening the subsystem together. Time spent inside `Prompter` calls (host key question, password, passphrase) is not counted: `PromptClock` pauses the deadline while a prompt is open, so a user who reads a fingerprint for a minute does not get a timeout.
- Status lines go to `ctx.log` with `ctx.source`: connecting, TCP established, negotiated kex/host key/cipher/MAC (and later re-keys), host key fingerprint and verdict, the auth method tried and used, SFTP version and extensions, chunk sizes, every operation. Server banners are logged as responses. Passwords, passphrases and key material are never logged; the auth tests check that the password and passphrase do not appear in the log.
- SFTP subsystem: `request_subsystem` with want-reply, so a server without SFTP gives `Unsupported` instead of a hang. russh-sftp request timeout is `max(3 x ctx.timeout, 60 s)`; it only fires if one request gets no reply for that long.
- Several connections are independent `Handle`s with no shared state except the `TrustStore` and the known_hosts file; `eight_concurrent_connections` runs 8 at once.
- `close()` closes the SFTP channel and sends `SSH_MSG_DISCONNECT`. Dropping the backend without `close()` also ends the connection when the russh session task sees the handle gone.

## Host keys

- Fingerprint: `SHA256:` + base64 without padding of SHA-256 of the key blob, same as `ssh-keygen -l`.
- Files: every path in `ctx.known_hosts_read` is parsed (missing files are fine). Supported: plain host lists with commas, `[host]:port` for non-22 ports, `*` and `?` wildcards, `!` negation, hashed `|1|salt|hash` (HMAC-SHA1 of the label), several key types per host, comments and blank lines. Lines whose key does not decode or whose type does not match the blob are skipped.
- Markers: `@revoked` makes a matching key fail with `HostKeyRejected` without asking. `@cert-authority` lines are ignored for plain keys: they never trust a key and never count as a changed key. Host certificates are not validated (russh hands the certificate to `check_server_key`; Wherry treats the certificate's key as the host key). Unknown markers skip the line.
- Verdict: exact match of label and key gives trusted. Otherwise, if the host label is known with any other key, the result is `Changed { old_fingerprint }`, preferring an old key of the same type for the shown fingerprint. If the label is unknown, the session trust store is asked first, then `Prompter::host_key` with `HostKeyCheck::New`.
- `Reject` gives `Error::HostKeyRejected(host:port)`. `AcceptOnce` stores the key in `ctx.trust` for the session. `AcceptAlways` also appends `host keytype base64` (or `[host]:port keytype base64`) to `ctx.known_hosts_write`, creating the directory and adding a missing final newline first. New lines are not hashed so users can read them; `ssh-keygen -F` finds them (tested). Old lines are kept: an exact match wins over a changed entry, so an accepted new key works next time while the old line stays visible to `ssh`.

## Authentication

- `Password`: `site.secret` or, when missing, `Prompter::secret`. Password auth first; if the server refuses and offers `keyboard-interactive`, that runs with the same password answering the first non-echo prompt. Further prompts in later rounds (OTP and similar) go to `Prompter::secret` with the server's prompt text; at most 10 rounds.
- `Ask`: same flow, but the password is always asked through the prompter (or taken from `site.secret` if the caller already filled it).
- `KeyFile`: the file is read and decoded with russh `decode_secret_key`, which takes OpenSSH, PKCS#1 RSA PEM, PKCS#8, encrypted PKCS#5/PKCS#8 and PuTTY keys. An encrypted key uses `site.secret` as passphrase first, then asks `Prompter::secret`; a wrong passphrase gives `Error::Auth("wrong passphrase ...")`. macOS `ssh-keygen -m PKCS8` (LibreSSL) writes ECDSA keys with explicit curve parameters instead of the curve OID, which russh rejects; `keyfile.rs` rewrites such an unencrypted PKCS#8 key into SEC1 with the explicit parameters, a form russh reads. The encrypted variant of that format is not handled; the error message for any unreadable key points to `ssh-keygen -p -f <key>`, which rewrites it in OpenSSH format. RSA keys sign with the hash the server announces in `server-sig-algs`; without that list rsa-sha2-512 is tried, then ssh-rsa.
- `Agent`: on Unix `SSH_AUTH_SOCK`; on Windows the OpenSSH agent pipe (`SSH_AUTH_SOCK` if it names a pipe, else `\\.\pipe\openssh-ssh-agent`) and then Pageant, through russh's `connect_named_pipe` and `connect_pageant`. Every identity is offered in order. No socket, an empty agent or all keys refused give `Error::Auth`. The Windows path compiles (`cargo check --target x86_64-pc-windows-gnu`) but was not run on Windows.
- `Anonymous`: `none` auth.
- The user name is `site.user`, else `$USER`/`$USERNAME`.
- Every failure after the server answered maps to `Error::Auth` with the methods the server still offers. Connection-level failures stay `Connection`/`Timeout`.

## Operations

- `home`: `realpath(".")`.
- `list`: `opendir`/`readdir` until EOF, `.` and `..` skipped. Owner and group come from the long name (`ls -l` format, OpenSSH puts names there), else from attrs. Symlinks are resolved with `stat` (kind of the target) and `readlink` (`link_target`), 32 at a time; a broken link stays `EntryKind::Other` with `is_link`.
- `list_many`: the same listing for many directories at once, 32 in flight on the one SFTP channel (`buffered(32)`, so results come back in the order asked). The folder scan of a download uses it; one directory's error does not stop the others.
- `stat`: `lstat`, and for a link also `stat` + `readlink` as in `list`.
- `download(offset)`: open for read, pipelined reads from `offset` (see below), close. Returns bytes written.
- `upload(offset)`: offset 0 opens with WRITE|CREAT|TRUNC. A non-zero offset opens WRITE only (the file must exist), then `fsetstat(size = offset)` cuts whatever lies past the offset so the result is exactly the local file, like `LocalBackend`. Close errors are returned, since some servers report write errors only on close.
- `upload_resume_offset`: overrides the default. It takes the remote size but steps back by one write window (chunk x depth) rounded down to a chunk, because SFTP writes in flight when a connection dies may have landed out of order: the remote size then overstates what is contiguous. A file that is not a regular file or is already as large as the source resumes at 0.
- `mkdir`, `remove_file`, `remove_dir`: plain requests; `mkdir` on an existing path gives `AlreadyExists` (OpenSSH answers a bare `SSH_FX_FAILURE`, so the backend stats the path to tell).
- `rename`: `posix-rename@openssh.com` when the server advertises it (overwrites the target like `LocalBackend` and `rename(2)`), otherwise plain SFTP rename (fails if the target exists, mapped to `AlreadyExists`).
- `chmod`: `setstat` with the permission bits (`& 0o7777`).
- `set_mtime`: `setstat` with mtime and the current atime (SFTP v3 sets both or neither). Times outside the u32 range are clamped.
- Caps: chmod, both resumes, rename of directories, set_mtime, empty dirs. `checksum` see below.

## Transfers

- Chunk sizes follow `limits@openssh.com` when the server has it: OpenSSH 8.7+ answers 255 KiB reads and writes. Without it reads are 64 KiB and writes 32 KiB, the sizes every server since the draft accepts. Requests in flight: 8 MiB / chunk, clamped to 16..64, so 32 x 255 KiB against OpenSSH.
- Download: a `FuturesOrdered` of read requests. The window starts at 4 requests and grows by one with each full reply up to the depth, so small files do not trigger dozens of reads past EOF. Replies are written in order.
- Short reads are legal in SFTP. A reply shorter than asked leaves a gap: the gap is filled with sequential reads, and the chunk size shrinks to what the server actually sends so the pipeline stops creating gaps. If EOF arrives while a gap is open, the file size (requested once with `fstat` when the transfer starts, without waiting for it) decides whether the gap is real data or the end. This was a real bug found with a test server that caps reads at 20000 bytes: without the check the tail after the last short read was lost.
- Upload: `write_nowait` requests kept in a queue of depth `write_depth`; progress is reported when the server confirms a write, not when it is sent, so a cut connection never reports bytes that are not on the server.
- Errors: SFTP status codes map to `NotFound` (with the path), `PermissionDenied`, `Unsupported`, `Connection` (no connection, connection lost, closed channel), `Protocol` (bad message, unexpected packet, more data than asked, replies out of order), `Timeout`; generic `SSH_FX_FAILURE` becomes `Other("path: server message")`. russh errors map to `Connection` for I/O and closed sessions, `Timeout`, `Unsupported` for no common algorithm or refused channels, `Protocol` for kex and signature errors. A connection cut mid-transfer gives an error with `is_retryable()` and `needs_new_connection()` (tested through `FaultProxy`).

## Remote checksums

Decision: SHA-256 through the `check-file-name` extension when the server advertises `check-file`/`check-file-name`, else one `exec` per file of `sha256sum -- '<path>'`, falling back to `shasum -a 256 -- '<path>'`.

- The path is single-quoted for a POSIX shell (`'` becomes `'\''`). The command runs on a new session channel of the same connection; the client sends EOF right away and reads at most 64 KiB of stdout. The time limit is 15 s plus 1 s per 50 MB of the file size.
- Results: a 64-hex first word gives the hash and the command is cached for the connection. Exit 126/127 or no hash with a missing-command message tries the next command. A refused exec (`Failure` reply, as with `ForceCommand internal-sftp` or SFTP-only servers) or both commands missing marks exec as unavailable for the connection: later calls return `Ok(None)` without network traffic. Any other failure (file unreadable, timeout) returns `Ok(None)` for that file only. A connection that dies during the checksum is not a refusal: when the session is closed (or the `stat` before the command fails with a connection error) the call returns `Error::Connection`, and the engine reconnects, resumes at the end of the file and checksums again. Before this, a session killed during `sha256sum` was taken for "the server does not run commands", and the file was accepted with a size check only.
- `caps().checksum` is `Some(Sha256)` until exec has been shown not to work, and `None` after that. It is not probed at connect time, which would cost two extra round trips on every connection, most of them never verifying anything. The engine therefore may ask once and get `None`; that answer comes back fast (the test requires under 5 s for the first call and under 0.5 s afterwards).
- Caveat: when the SFTP subsystem is chrooted but exec is not (rare; possible with custom servers), the shell sees another file system and could hash a different file. That gives a checksum mismatch error, never a silent pass. OpenSSH with `ChrootDirectory` forces `internal-sftp` for every session, so exec is refused there.
- Not used: `md5-hash`/`md5sum` (MD5 is weak and would not match Wherry's SHA-256), `hashsum`-style extensions of other vendors (no server at hand to test).

## Protocol quirks seen

- OpenSSH `mkdir` and `rename` on an existing target answer `SSH_FX_FAILURE` with no detail; the backend stats to report `AlreadyExists`.
- asyncssh with a chroot returns `readlink` targets as absolute paths inside the chroot (`/work/dir/file.bin`), OpenSSH returns the link text as stored (`file.bin`).
- asyncssh without `limits@openssh.com` returns short reads when the client asks for more than it wants to send; the test server option `--max-read` reproduces that.
- OpenSSH's own channel window is 2 MiB with 32 KiB packets; russh's 16 MiB window only matters for downloads on long links. On loopback the window size made no measurable difference (4 to 64 MiB, below).
- macOS ssh-keygen writes PKCS#8 ECDSA keys with explicit curve parameters (see Authentication); found because `key_auth_ecdsa_pkcs8` passed on Linux (OpenSSL 3 writes the curve OID) and failed on the Mac.
- russh-sftp without its `raw-string` feature decodes file names as UTF-8 lossily. Names that are not UTF-8 show with replacement characters and cannot be opened. Turning on `raw-string` changes its public types to bytes; that and a byte-preserving `Entry` name are left for later.

## Tests

Servers (in `wherry-testkit`):
- `sshd.rs`: `/usr/sbin/sshd -D -e -f <temp config>` on a free 127.0.0.1 port, run as the current user, with a fresh ed25519 host key, `UsePAM no`, `StrictModes no`, pid file and `authorized_keys` in the temp dir, `Subsystem sftp internal-sftp`, `PermitRootLogin prohibit-password` when running as root. It generates client keys: plain ed25519, passphrase-protected ed25519, RSA in PKCS#1 PEM, ECDSA in PKCS#8 and one key that is not authorized. `start_agent()` runs `ssh-agent -D -a <sock>` and loads the key; the agent is killed by PID on drop.
- `asyncssh.rs` + `servers/asyncssh_server.py`: asyncssh with password and/or keyboard-interactive auth, an SFTP root in a temp dir, and switches for the `check-file-name` extension, no `limits@openssh.com`, and capped reads. Installed by `scripts/test-env/sftp.sh` (part of `scripts/test-env.sh`); tests fail with a message naming that script when asyncssh is missing.

Test files: `tests/auth.rs`, `tests/hostkeys.rs`, `tests/agent.rs`, `tests/ops.rs`, `tests/transfer.rs`, `tests/bench.rs` (ignored benchmark), unit tests in `src/*`.

Run: `cargo test -p wherry-sftp`. Benchmark: `cargo test --release -p wherry-sftp --test bench -- --ignored --nocapture` (`WHERRY_BENCH_MIB`, `WHERRY_BENCH_RUNS`, `WHERRY_BENCH_ONLY_OURS=1` to skip the OpenSSH clients).

## Measurements

Method: `tests/bench.rs`, release build. One OpenSSH sshd from `sshd.rs` on 127.0.0.1 with `internal-sftp`, a 1 GiB file of pseudo-random bytes, local disk on both sides. Each client runs the same transfer; the best of 2 runs counts; time is wall clock around the transfer (for `sftp` and `scp` it includes process start and the SSH handshake, about 30-60 ms, under 5% here). Wherry results are checked with SHA-256. OpenSSH clients run with `-F /dev/null`, the test key and default ciphers (chacha20-poly1305), and again with `-c aes128-gcm@openssh.com` because Wherry prefers AES-GCM. `scp` is measured in its default SFTP mode and with `-O` (legacy protocol). MB = 10^6 bytes.

Shared Linux machine (AMD EPYC 7B13 container, Ubuntu 24.04.5, OpenSSH 9.6p1 server and clients; negotiated kex curve25519-sha256 since 9.6 offers no ML-KEM):

| client | download MB/s | upload MB/s |
|---|---|---|
| Wherry (aes128-gcm, 32 x 255 KiB) | 861 | 942 |
| `sftp -b` (chacha20-poly1305) | 424 | 405 |
| `sftp -b -c aes128-gcm@openssh.com` | 558 | 597 |
| `scp` (SFTP mode) | 437 | 394 |
| `scp -O` | 409 | 384 |

On Linux Wherry is about 1.55x faster than OpenSSH `sftp` with the same cipher and 2.0-2.3x faster than `sftp` with its default cipher. Window and packet size on Linux (Wherry only, best of 3, download/upload MB/s): 16 MiB window and 65535 packet 813/954, 32 KiB packet 839/878, 64 MiB window 907/946, 4 MiB window 953/945. The spread is run-to-run noise on a shared machine; 16 MiB stays as the default for long fat links.

Mac (Apple M4 Max, macOS 27.2.1, OpenSSH 10.5p1 server and clients; kex mlkem768x25519-sha256; load average 5-10 from other work during the run):

| client | download MB/s | upload MB/s |
|---|---|---|
| Wherry (aes128-gcm, 32 x 255 KiB) | 2048 | 1631 |
| `sftp -b` (chacha20-poly1305) | 339 | 394 |
| `sftp -b -c aes128-gcm@openssh.com` | 745 | 868 |
| `scp` (SFTP mode) | 347 | 400 |
| `scp -O` | 352 | 395 |

On the Mac Wherry is about 2.7x (download) and 1.9x (upload) faster than OpenSSH `sftp` with the same cipher, and 4-6x faster than `sftp` with its default cipher. russh re-keys after each GiB; the re-key shows in the log and costs nothing visible.

`round_trip_256_mib_random_file` also prints MB/s in debug builds; those numbers are not meaningful for throughput.
