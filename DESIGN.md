# Wherry: design

Wherry is a dual-pane file transfer client for SFTP, FTP, FTPS, S3 and WebDAV in one native binary.
A wherry is a light river boat that carried goods and people between two banks. The name has nothing to do with
FileZilla; FileZilla appears only in the tagline, as a comparison. Wherry is not affiliated with FileZilla or Tim Kosse,
and it contains no FileZilla code or assets.

The code carries no comments. Everything that would be a comment lives here and in each crate's `DESIGN.md` (section 6).

## 1. Layout of the workspace

| Crate | What it holds |
|---|---|
| `wherry-core` | Shared types and the `Backend` trait: `Entry`, `Site`, `Protocol`, `Error`, `Caps`, `Checksum`, `Log`, `Prompter`, `TrustStore`, the TLS verifier that asks the user, and `LocalBackend` |
| `wherry-sftp` | SFTP over russh and russh-sftp |
| `wherry-ftp` | FTP and FTPS (explicit and implicit, passive and active), hand-written over tokio and tokio-rustls |
| `wherry-s3` | S3 and S3-compatible storage over reqwest with hand-written SigV4 |
| `wherry-dav` | WebDAV over reqwest |
| `wherry-xfer` | The transfer engine: queue, workers, resume, conflicts, retries, verification, transfer log |
| `wherry-testkit` | Test-only helpers that start local servers on 127.0.0.1 and stop them by PID |
| `wherry` | The GUI binary (egui) and `connect::ProtocolConnector`, which picks a backend by protocol |

Dependency direction: every crate depends on `wherry-core`; `wherry-xfer` depends only on `wherry-core`;
`wherry` depends on everything. Protocol crates never depend on each other.

## 2. The contract every backend implements

`wherry_core::Backend` (async, `#[async_trait]`, used as `Box<dyn Backend>`):

- `home()`: the directory to show after connecting (SFTP: realpath of `.`, FTP: `PWD`, S3: `/`, WebDAV: the base path).
- `list(path)`, `stat(path)`: remote paths are absolute, `/`-separated, normalised by `wherry_core::path`.
  `Entry.kind` is already resolved through symlinks (`is_link` says it was a link). A missing path is `Error::NotFound`.
- `download(path, offset, sink, progress)`: streams bytes from `offset` into `sink`, calls `progress(delta)` as bytes arrive, returns the byte count.
- `upload(path, offset, size, source, progress)`: `source` is already positioned at `offset`; `offset == 0` creates or truncates, `offset > 0` continues a partial upload.
- `upload_resume_offset(path, total)`: where an upload of `total` bytes can continue. The default reads the remote size; S3 overrides it with the parts of an unfinished multipart upload.
- `mkdir`, `rename`, `remove_file`, `remove_dir` (empty directory), `chmod`, `set_mtime`, `checksum`, `close`.
- `caps()` says what works: chmod, resume in each direction, directory rename, mtime, which hash `checksum()` returns, and whether empty directories exist.

Each protocol crate exports `pub async fn connect(site: &Site, ctx: &ConnectCtx) -> Result<Box<dyn Backend>>`.
`ConnectCtx` carries the `Prompter` (GUI dialogs), the `TrustStore`, the known_hosts files, the `Log` and a timeout.

Errors: `Error::is_retryable()` decides whether the engine retries, and `Error::needs_new_connection()` whether it drops the connection first.

## 3. Trust: host keys and certificates

- SFTP host keys are checked against `~/.ssh/known_hosts` and Wherry's own `known_hosts` file. A new or changed key goes to `Prompter::host_key`.
  "Accept once" is remembered in the `TrustStore` for the session, so transfer connections do not ask again; "Always" appends to Wherry's `known_hosts`.
- TLS (FTPS, HTTPS for S3 and WebDAV) uses `wherry_core::tls::PromptingVerifier`. It accepts certificates that chain to the system roots,
  or whose SHA-256 fingerprint the user trusted before. Otherwise the handshake fails and the verifier keeps the certificate;
  the backend calls `tls::ask_about_rejected_cert`, and if the user accepts, connects again. rustls verifiers are synchronous, so asking during the handshake is not possible.
- All TLS uses rustls with the ring provider, so there is no OpenSSL and no aws-lc in the binary.

## 4. GUI toolkit: egui (eframe 0.38, glow backend)

Chosen for a small, fast, single native binary:
- Pure Rust; the binary links only system GL, X11 or Wayland on Linux, and nothing extra on macOS and Windows. No GTK, Qt or webview runtime.
- The Windows build cross-compiles without a C++ toolchain.
- Immediate mode fits a window that is mostly live data: queue progress, speeds and logs redraw without a model and view layer.
- `egui_extras::TableBuilder` draws only visible rows, so a queue or listing with tens of thousands of rows stays fast.
- winit delivers files dropped from the OS on all three platforms.
- glow (OpenGL) instead of wgpu: smaller binary and faster start; it works under Xvfb with Mesa llvmpipe.

Considered and not chosen: Slint (good and small, but its licence is GPL or a royalty-free licence with attribution terms, and its tables are less mature);
iced (larger binary, slower start); GTK 4 (not native on macOS or Windows and a large runtime); FLTK (needs a C++ build and looks dated); Tauri (a webview, the opposite of the point).
Costs of egui: widgets are drawn by the app, not by the OS, and v1 cannot drag files out of the window into Finder or Explorer.

## 5. Measured against FileZilla

All numbers from 22.12.2026, release builds (`opt-level = "s"`, fat LTO, stripped). Like is compared with like:
Linux with Linux, macOS with macOS. MB is 10^6 bytes.

Machines: a shared AMD EPYC 7B13 Linux machine (Ubuntu 24.04.5 in a container, Xvfb at 1280x800, Mesa llvmpipe for
OpenGL, load 20 to 30 from other builds), and an Apple silicon MacBook (macOS, Retina display, load about 20).
FileZilla versions: 3.66.5 from Ubuntu's own package (`apt-get install filezilla`; Flathub's build needs bubblewrap,
which the container does not allow) and the official 3.72.1 `macos-arm64.app.tar.bz2` from filezilla-project.org
(notarized, Developer ID Tim Kosse), unpacked into a scratch folder and deleted afterwards.

| | Wherry | FileZilla |
|---|---|---|
| Linux: what you install | one 14,879,608-byte binary | 8 packages, 37,790 KiB (38.7 MB) installed by dpkg, on top of GTK 3 |
| macOS: what you install | one 10,104,672-byte binary | a 42,838,005-byte `.app` (13,804,907-byte download) |
| Windows | one 11,031,040-byte `.exe` | not measured |
| Linux: window on screen, first start / median of 5 more | 278 / 248 ms | 465 / 340 ms |
| macOS: window on screen, first start / median of the next 11 | 506 / 645 ms | 1,685 / 1,127 ms |
| Linux: memory 8 s after start (PSS, median of 6) | 94,037 KiB | 87,218 KiB |
| macOS: memory 8 s after start (`footprint`, median of 12) | 125 MB | 136 MB |
| Linux: SFTP download of 1 GiB over loopback, 3 runs | 731, 710, 704 MB/s | 472, 680, 710 MB/s |
| Linux: SFTP upload of 1 GiB over loopback, 3 runs | 735, 732, 788 MB/s | 403, 407, 452 MB/s |

How:
- Start time: a small launcher starts the program and polls the window list (`xdotool search --onlyvisible --pid` on
  Linux, `CGWindowListCopyWindowInfo` on macOS) every 2 to 3 ms until a window of the program is on screen. Each app got
  a fresh HOME or config folder, so the first start includes writing its settings; FileZilla's first start also shows
  its welcome dialog. The two apps were alternated: 6 starts each on Linux, 12 each on macOS in two rounds (the
  second round started with FileZilla). The Mac's load average was 17 to 45 during those runs, which is why the
  macOS times are higher than Linux's; an earlier run in two blocks at a load of about 20 gave medians of 281 ms for
  Wherry and 576 ms for FileZilla.
- Memory: 8 s after the window appeared, `/proc/PID/smaps_rollup` (Pss) on Linux and `footprint -p` on macOS. On Linux
  under Xvfb, Mesa's software OpenGL (libLLVM and libgallium) accounts for 47 MB of Wherry's PSS; Wherry's own heap is
  24 MB. On macOS 71 MB of Wherry's footprint are the window's IOSurface buffers on a Retina display; the heap is 18 MB.
  Idle memory is about the same as FileZilla's, not better. During start-up Wherry's footprint peaks at 297 to 339 MB on
  macOS (FileZilla 140 to 143 MB) before it settles; the cause is not investigated yet.
- SFTP: OpenSSH sshd 9.6p1 on 127.0.0.1, key login through ssh-agent for both clients, a 1 GiB file of random bytes,
  local disk on both sides. Each client was driven through its own window (double-click the file), and a script polled
  the target file's size every 5 ms; the number is 1 GiB divided by the time from the first byte to the full size.
  Wherry also checked each file with SHA-256 afterwards (not counted); FileZilla does not check.
- Library-level SFTP numbers against OpenSSH `sftp` and `scp` are in `crates/wherry-sftp/DESIGN.md`.

The demo GIF and screenshots in `docs/` were recorded under Xvfb with ffmpeg and xdotool against a chrooted OpenSSH
sshd and a local MinIO: `cargo run --example demo_servers` starts the MinIO side and writes the site file. Wherry itself
ran in a chroot holding only the libraries it maps, so the local side shows a plain `/home/sam`.

## 6. Notes per crate

- [`crates/wherry-core`](crates/wherry-core): the contract above.
- [`crates/wherry-sftp/DESIGN.md`](crates/wherry-sftp/DESIGN.md): russh, authentication, host keys, pipelining, checksums, benchmark.
- [`crates/wherry-ftp/DESIGN.md`](crates/wherry-ftp/DESIGN.md): why hand-written, TLS session reuse, listings, vsftpd interop.
- [`crates/wherry-s3/DESIGN.md`](crates/wherry-s3/DESIGN.md): SigV4, addressing styles, multipart resume, ETag checks.
- [`crates/wherry-dav/DESIGN.md`](crates/wherry-dav/DESIGN.md): PROPFIND parsing, auth, server quirks.
- [`crates/wherry-xfer/DESIGN.md`](crates/wherry-xfer/DESIGN.md): queue, workers, resume, conflicts, retries, verification.
- [`crates/wherry/DESIGN.md`](crates/wherry/DESIGN.md): the window, the site store and keychain, FileZilla import, start time, binary size.
- [`crates/wherry-testkit/DESIGN.md`](crates/wherry-testkit/DESIGN.md): local test servers, Windows, CI and releases.
