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

Release builds (`opt-level = "s"`, fat LTO, stripped). Like is compared with like: Linux with Linux, macOS with macOS.
MB is 10^6 bytes. The transfer numbers and sizes are from 23.12.2026; start time and memory are from 22.12.2026 and
were not measured again.

Machines: a shared AMD EPYC 7B13 Linux machine (Ubuntu 24.04.5 in a container, Xvfb, Mesa llvmpipe for OpenGL, a load
average of 4 to 24 from other jobs during the runs), and an Apple silicon MacBook (macOS, Retina display). FileZilla
versions: 3.66.5 from Ubuntu's own package (`apt-get install filezilla`; Flathub's build needs bubblewrap, which the
container does not allow) and the official 3.72.1 `macos-arm64.app.tar.bz2` from filezilla-project.org, unpacked into a
scratch folder and deleted afterwards.

### Transfers (Linux, 23.12)

| SFTP, default settings in both apps | Wherry | FileZilla 3.66.5 | Runs |
|---|---|---|---|
| Upload a website: 600 files in 613 folders (105.0 MB), 100 ms round trip | 153.7 s | 590.6 s | 3 and 2 |
| Download a website: 600 files in 613 folders (90.6 MB), 100 ms round trip | 94.7 s | 676.5 s | 3 and 2 |
| The same upload and download, Wherry set to 2 transfers at a time | 307.7 s and 204.2 s | | 1 each |
| Download one 268 MB file, 100 ms round trip | 76.2 MB/s | 38.3 MB/s | 5 and 5 |
| Upload one 268 MB file, 100 ms round trip | 19.8 MB/s | 19.9 MB/s | 5 and 5 |
| Download one 1,074 MB file over loopback | 686 MB/s | 503 MB/s | 5 and 5 |
| Upload one 1,074 MB file over loopback | 705 MB/s | 355 MB/s | 5 and 5 |

Medians. The runs of each row, in MB/s: 268 MB download over 100 ms, Wherry 76.2, 76.0, 76.5, 76.2, 76.5 and FileZilla
38.2, 38.4, 38.3, 38.2, 38.3; upload, Wherry 19.8, 18.3, 19.8, 19.8, 19.8 and FileZilla 20.0, 19.8, 19.9, 19.9, 19.1;
1,074 MB download over loopback, Wherry 724.7, 647.4, 686.1, 671.7, 704.3 and FileZilla 489.3, 502.8, 478.1, 518.1,
517.0; upload, Wherry 693.1, 705.0, 683.4, 734.5, 765.3 and FileZilla 332.9, 350.0, 354.7, 370.8, 390.7.
Website runs, in seconds: upload, Wherry 153.7, 155.5, 153.5 and FileZilla 589.5, 591.7; download, Wherry 94.7, 95.9,
94.6 and FileZilla 676.5, 676.4. A FileZilla website run takes about ten minutes, so it ran twice per direction; its two
runs differ by less than 0.4 %. Before the batched folder listing (`crates/wherry-xfer/DESIGN.md`), one Wherry website
download took 246.7 s.

How:
- Server: OpenSSH sshd 9.6p1 on 127.0.0.1, key login through ssh-agent for both clients, files of random bytes, both
  sides in RAM (`/dev/shm`), so the disk does not limit either app.
- The 100 ms round trip: `scripts/bench/delayproxy.py`, a TCP proxy in front of sshd that holds every chunk for 50 ms in
  each direction. It does not cap bandwidth.
- Each app starts with a fresh config folder and its default settings. Wherry runs up to 4 transfers at once and checks
  each file with SHA-256 after it arrives; FileZilla runs up to 2 at once and does not check. One file uses one
  connection in both apps.
- Each app is driven through its own window by xdotool: double-click the file or folder in the list. A script polls
  the target's size, every 5 ms for one file and every 50 ms for a folder tree. The time runs from the first byte on
  disk to the last byte of the last file, so connecting and Wherry's SHA-256 checks of single files are outside it.
  The apps take turns, and the order flips each run. The harness is `scripts/bench/run.py`.
- Both apps stop at about 20 MB/s on the 100 ms upload. That is what OpenSSH's SSH channel window of 2 MiB allows at a
  100 ms round trip: 2 MiB per round trip is 21 MB/s.
- The website trees are 600 files of 2 KB to 2.9 MB (median 26 KB, 461 of them under 100 KB) in 613 folders: ten
  section folders, each holding one folder per page. A copy of many small files costs round trips per file and per folder rather than bandwidth. Wherry
  lists up to 32 folders at once on one connection and starts transferring while it lists (see
  `crates/wherry-xfer/DESIGN.md`).
- The GIF at the top of the README: both apps on one Xvfb screen at 2x scale, each through its own delay proxy to the
  same sshd, recorded with ffmpeg at 15 frames per second. Its timers run from the double-click to the frame where the
  file's row leaves the queue, so Wherry's 5.5 s include its SHA-256 check; FileZilla's 9.0 s include the second
  connection it opens for the transfer. First byte to last byte in that run: Wherry 76.1 MB/s, FileZilla 38.1 MB/s.
- Library-level SFTP numbers against OpenSSH `sftp` and `scp` are in `crates/wherry-sftp/DESIGN.md`.

### Size, start time and memory

| | Wherry | FileZilla |
|---|---|---|
| Linux: what you install (23.12) | one 15,205,616-byte binary | 8 packages, 37,790 KiB (38.7 MB) installed by dpkg, on top of GTK 3 |
| macOS: what you install (23.12) | one 10,420,592-byte binary in a 5,075,554-byte zip | a 42,838,005-byte `.app` (13,804,907-byte download) |
| Windows (23.12) | one 11,398,144-byte `.exe` (`x86_64-pc-windows-gnu`) | not measured |
| Linux: window on screen, first start / median of 5 more (22.12) | 278 / 248 ms | 465 / 340 ms |
| macOS: window on screen, first start / median of the next 11 (22.12) | 506 / 645 ms | 1,685 / 1,127 ms |
| Linux: memory 8 s after start (PSS, median of 6, 22.12) | 94,037 KiB | 87,218 KiB |
| macOS: memory 8 s after start (`footprint`, median of 12, 22.12) | 125 MB | 136 MB |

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
- The Linux binary grew from 14,879,608 bytes on 22.12 to 15,205,616 with the master-password file for saved passwords
  (Argon2id and XChaCha20-Poly1305), the tab strip and the filters.

`docs/main-window.png` was taken under Xvfb at 2x scale against a chrooted OpenSSH sshd. Wherry itself ran in a chroot
holding only the libraries it maps, so the local side shows a plain `/home/sam`; its sites came from a FileZilla
`sitemanager.xml` through the first-run import.

## 6. Notes per crate

- [`crates/wherry-core`](crates/wherry-core): the contract above.
- [`crates/wherry-sftp/DESIGN.md`](crates/wherry-sftp/DESIGN.md): russh, authentication, host keys, pipelining, checksums, benchmark.
- [`crates/wherry-ftp/DESIGN.md`](crates/wherry-ftp/DESIGN.md): why hand-written, TLS session reuse, listings, vsftpd interop.
- [`crates/wherry-s3/DESIGN.md`](crates/wherry-s3/DESIGN.md): SigV4, addressing styles, multipart resume, ETag checks.
- [`crates/wherry-dav/DESIGN.md`](crates/wherry-dav/DESIGN.md): PROPFIND parsing, auth, server quirks.
- [`crates/wherry-xfer/DESIGN.md`](crates/wherry-xfer/DESIGN.md): queue, workers, resume, conflicts, retries, verification.
- [`crates/wherry/DESIGN.md`](crates/wherry/DESIGN.md): the window, the site store and keychain, FileZilla import, start time, binary size.
- [`crates/wherry-testkit/DESIGN.md`](crates/wherry-testkit/DESIGN.md): local test servers, Windows, CI and releases.
