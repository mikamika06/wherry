# Test kit, test servers on Windows, CI and releases

## What the test kit does on Windows

- `env::venv_python()` is `venv/Scripts/python.exe` on Windows and `venv/bin/python` elsewhere.
- `env::which(name)` looks for `name` plus `std::env::consts::EXE_SUFFIX`, so `which("minio")` finds
  `minio.exe` in `.test-env/bin` or on `PATH`.
- `env::real_path(p)` canonicalizes and strips the `\\?\` prefix that `canonicalize` adds on Windows.
  Python, asyncssh's chroot and MSYS tools do not handle verbatim paths, and the canonical path also turns
  8.3 short names such as `RUNNER~1` in `%TEMP%` into long ones. `project_root()`, the asyncssh root and the
  sshd root use it.
- `ServerProcess::stop` on Windows runs `taskkill /F /T /PID <pid>` before `Child::kill`. The venv's
  `python.exe` is a launcher that starts the real interpreter as a child, so killing only the launcher's PID
  could leave the server running. The `Child` handle is still open at that point, so the PID cannot have been
  reused. Elsewhere it is still `kill` on the exact PID.
- Every server gets `PYTHONUTF8=1`, so Python writes its log as UTF-8 on Windows too (cp1252 otherwise).
  Logs are read with `from_utf8_lossy`, so one odd byte can no longer hide a ready line.
- `env::host_fs_allows(name)` says whether the host file system can hold a file name. On Windows that rules
  out `<>:"/\|?*`, control characters and a trailing space or dot. The WebDAV conformance test and the MinIO
  special-key test skip such names on Windows: rclone stores `?` as a full-width `？`, and wsgidav and MinIO on
  Windows refuse them, so the server-side file check would fail for reasons the client has no part in. The
  WebDAV mock test still covers all names on every OS.
- The Python import checks (`env::python_check`) run with stdin set to null and capture the output.
  With an inherited stdin that is not a valid handle, Windows Python stops with `init_sys_streams: can't
  initialize sys standard streams`, which showed up under wine; the check now also prints Python's own error.
- `servers/asyncssh_server.py` converts the mapped path with asyncssh's `_to_local_path` before it opens a file
  for `check-file-name`. On Windows `map_path` returns an SFTP-style `/C:/...` path that `open` cannot use.
- The asyncssh host key is made by asyncssh itself (`asyncssh::generate_host_key`, `generate_private_key`,
  `get_fingerprint('sha256')`), so the asyncssh tests need no `ssh-keygen`. The key and fingerprint have the
  same format as before. `sshd::generate_key` still uses `ssh-keygen` for the OpenSSH tests.

## Fault proxy and the end-to-end resume tests

`proxy::FaultProxy` forwards TCP to a test server, counts the bytes in both directions, and can cut every connection
(`cut_all`), refuse new ones for a while (`outage`), cut after a byte count (`cut_after_bytes`), or hold traffic at a
byte mark (`hold_at`, `held`, `release`). A hold stops every pipe from forwarding once the total reaches the mark,
until the mark moves.

The pipe that crosses the `cut_after_bytes` mark stops forwarding right after that read, then every connection is cut.
It used to only signal the cut and keep looping: on loopback its reads and writes were always ready, so a 3 MiB S3
download (about 32 reads of 64 KiB, below tokio's cooperative budget) could finish before the cut was acted on, and
`range_download_resume` failed on a GitHub runner with the whole body downloaded.

`wherry/tests/e2e_resume.rs` uses the hold for SFTP, S3 and WebDAV: it sets the mark at 30% of the tree's bytes, cuts
when `held()` is true, moves the mark to 60%, cuts again and releases. The cut therefore always lands while data is
moving. Polling the byte count every 5 ms was not enough: on a loaded Mac the poll woke late, the three 40 MiB files
had already been sent, and the cut hit sessions that were only verifying, so the test saw no retried or resumed job in
about half the runs. FTPS cannot use the hold because its data connections do not go through the proxy (only the
control connection does), so that test still polls the bytes on disk.

## Tests that do not run on Windows

Each is `#[cfg_attr(windows, ignore = "...")]` with the reason in the attribute.

| Test | Reason |
|---|---|
| `wherry-sftp/tests/auth.rs`: `key_auth_openssh_ed25519`, `key_auth_pem_rsa`, `key_auth_ecdsa_pkcs8`, `encrypted_key_passphrase_from_site`, `encrypted_key_passphrase_from_prompter`, `encrypted_key_wrong_passphrase_is_auth_error`, `unauthorized_key_is_auth_error`, `password_on_key_only_server_is_auth_error` | need OpenSSH `sshd` |
| `wherry-sftp/tests/hostkeys.rs`: all 8 tests | need OpenSSH `sshd` |
| `wherry-sftp/tests/transfer.rs`: all 5 tests | need OpenSSH `sshd` |
| `wherry-sftp/tests/ops.rs`: `every_backend_operation_openssh`, `checksum_via_exec` | need OpenSSH `sshd` |
| `wherry-sftp/tests/agent.rs`: `agent_auth`, `ask_without_password_tries_the_agent_first` | need `sshd` and a Unix-socket `ssh-agent` |
| `wherry/tests/e2e_resume.rs`: `sftp_big_tree_survives_killed_sessions` | needs `sshd`, `ps` and `kill` |

`wherry-sftp/tests/bench.rs` and `wherry-xfer`'s `bench_10000_small_files` were already `#[ignore]` everywhere.
Everything else runs on Windows: FTP and FTPS (pyftpdlib), S3 (MinIO), WebDAV (rclone, wsgidav), the asyncssh
SFTP tests including `gui_browse_sftp.rs`, the engine, the sites store and window, and the app's unit tests.

Assertions gated to Unix, because they check the server's host OS and not the client:

- `ops.rs` `exercise`: the symlink listing (no symlinks are made on Windows), the number of entries the final
  recursive delete removes (the three links are missing), and the mode read back after `chmod` (Windows has
  only a read-only bit).
- `ftp.rs`: the mode after `SITE CHMOD`, and `mode.is_some()` for MLSD entries. pyftpdlib offers the
  `unix.mode` fact only on POSIX. The LIST path still checks the mode on Windows.
- `gui_browse_sftp.rs`: the file mode on disk after chmod.

`e2e_resume.rs` `dir_bytes` now reads `std::fs::metadata(path)` instead of `DirEntry::metadata()`. On Windows the
latter comes from the directory entry, which NTFS updates only when the writer closes the file, so the progress
probe for the FTPS cuts would see 0 bytes for files still being written.

## Setup scripts

`scripts/test-env.sh` and `scripts/test-env/*.sh` source `scripts/test-env/lib.bash` (not `.sh`, so the runner
does not execute it as a part). It sets `HOST_OS` (`linux`, `darwin`, or `windows` for `MINGW*`, `MSYS*` and
`CYGWIN*`), `HOST_ARCH` and `EXE`, and has `find_python` (the first of `python3`, `python`, `py` that runs and is
3.9 or newer, so the Microsoft Store `python3` stub is skipped), `venv_python` (either venv layout) and
`ensure_venv`. On Windows:

- `dav.sh` downloads `rclone-<version>-windows-amd64.zip` and installs `rclone.exe`;
- `s3.sh` builds `minio.exe` with `GOOS=windows`, passes `GOPATH` through `cygpath -m`, and finds the binary
  in either `bin/windows_amd64/` (cross build) or `bin/` (native build); `nice` is used only where it exists;
- `sftp.sh` installs asyncssh and skips the OpenSSH check;
- `gui.sh` only prints which GUI tools are missing; no test needs xvfb, xdotool, ImageMagick or xclip.

## How this was checked without a Windows machine

On a shared AMD EPYC 7B13 Linux machine:

- `cargo test --workspace --no-run --target x86_64-pc-windows-gnu` compiles with no warnings, and
  `cargo clippy --workspace --all-targets --target x86_64-pc-windows-gnu` has no findings.
- Under wine64 9.0: the unit tests of all crates, `wherry-xfer/tests/engine.rs` (35 passed, 1 ignored),
  `wherry-s3` `sigv4` and `addressing`, `wherry-dav` `mock`, and `wherry` `sites_store`, `sites_filezilla`,
  `sites_window` all pass.
- The setup scripts' Windows branches ran with a fake `uname` that prints `MINGW64_NT-10.0-26100`: `dav.sh`
  fetched and unpacked `rclone.exe`; `s3.sh` took the Windows path with a stub `go` and wrote `minio.exe` and
  its stamp, and a second run found it. `s3.sh cross windows amd64` built the real `minio.exe` with Go 1.25.14.
- The server tests then ran as Windows programs against Windows servers, all under wine: that `rclone.exe`,
  that `minio.exe`, and Windows CPython 3.12.10 (the embeddable build, with the win_amd64 wheels of pyftpdlib,
  pyOpenSSL, cryptography, asyncssh, wsgidav and cheroot unpacked into it, in place of a venv). The FTP, WebDAV,
  S3, asyncssh SFTP and GUI browse tests and the S3, WebDAV and FTPS cases of `e2e_resume.rs` pass, and no server
  process is left behind. This found the stdin and `check-file-name` problems above and the removal count in
  `exercise`.
- `wherry.exe` (release, x86_64-pc-windows-gnu, 11,027,456 bytes) starts under wine on Xvfb and draws the main window with the
  local pane at `C:\users\root`.

Wine is not Windows: file sharing and locking, Defender, the venv launcher (the embeddable Python has none),
the MSVC toolchain and Git Bash are proven only by CI.

## Windows fix in the app

`wherry.exe` was a console program, so starting it from Explorer opened a console window next to the GUI.
`main.rs` now sets `windows_subsystem = "windows"` (not for its test harness) and calls
`AttachConsole(ATTACH_PARENT_PROCESS)` only before printing `--help`, `--version` or an argument error, and only
when stdout is not already a valid handle (a redirect or a pipe). Under wine, `wherry.exe --version` prints
`wherry 0.1.0`, an unknown option prints the error and usage and exits with 2, and `file` reports
`PE32+ executable (GUI)`.

## Secret scan

`gitleaks detect --no-banner` flagged three `private-key` matches, none of them secrets: the PEM template in
`wherry-sftp/src/keyfile.rs`, the P-256 and P-384 test vectors in its unit tests, and the header check in
`wherry-sftp/tests/auth.rs`. `.gitleaks.toml` keeps the default rules and allows that one rule in those two files
by path, so it still holds after history is rewritten (a `.gitleaksignore` would list commit hashes).

## CI (`.github/workflows/ci.yml`)

- Jobs: `test` on `ubuntu-latest` and `windows-latest`, and `macos` on `macos-latest` with
  `if: ${{ !github.event.repository.private }}`. The macOS job reuses the same steps through YAML anchors.
- The toolchain comes from `rust-toolchain.toml`: the channel is read with `sed` and installed with
  `rustup toolchain install`, which works the same with old and new rustup (rustup 1.28 stopped installing the
  active toolchain implicitly in some commands).
- Caches: `Swatinem/rust-cache`, `actions/setup-python` with the pip cache, and one `actions/cache` entry for
  `.test-env/bin/minio*` and `.test-env/bin/rclone*` keyed by OS, arch, the MinIO release tag and the rclone
  version, both read from the scripts. It is saved right after setup, so a failing test run does not throw away
  a MinIO build. `actions/setup-go` (Go 1.25 with its module and build cache) runs only on a cache miss.
- Linux installs `openssh-server` when `/usr/sbin/sshd` is missing. sshd runs as the runner user with
  `UsePAM no`; a non-root sshd cannot read `/etc/shadow`, so the locked-password check does not apply.
- Tests run with `TMPDIR`, `TMP` and `TEMP` under `$RUNNER_TEMP/wherry-tests`, with `--no-fail-fast`. Server
  logs are in the panic messages; on failure a last step prints every `*.log` left in that folder.
- Clippy (`-D warnings`) runs on Linux after the tests, so both results show.

## Releases (`.github/workflows/release.yml`)

On a `v*` tag, four build jobs run `cargo build --release --locked -p wherry --target <triple>`:

| Asset | Runner, target | Contents |
|---|---|---|
| `wherry-linux-x86_64.tar.gz` | `ubuntu-22.04`, `x86_64-unknown-linux-gnu` | folder `wherry-linux-x86_64/` with `wherry`, `LICENSE-*` and `README.md` |
| `wherry-windows-x86_64.zip` | `windows-latest`, `x86_64-pc-windows-msvc` | folder `wherry-windows-x86_64/` with `wherry.exe` and the same files |
| `Wherry-macos-arm64.zip` | `macos-latest`, `aarch64-apple-darwin` | `Wherry.app` |
| `Wherry-macos-x86_64.zip` | `macos-latest`, `x86_64-apple-darwin` (cross build) | `Wherry.app` |

- Linux builds on 22.04 so the binary needs glibc 2.35, not 2.39, and runs on Debian 12 and Ubuntu 22.04.
  The binary links only libc, libm and libgcc_s; X11, Wayland and GL are loaded at run time.
- The x86_64 Mac build is a cross build on the arm64 runner: `macos-13`, the last Intel image of that line,
  is retired.
- `Wherry.app` has `Contents/MacOS/wherry` and an `Info.plist` with `CFBundleExecutable` `wherry`,
  `CFBundleIdentifier` `io.github.mikamika06.wherry`, `CFBundleName` Wherry, the tag without `v` as
  `CFBundleShortVersionString` and `CFBundleVersion`, and `NSHighResolutionCapable`. It is signed ad hoc
  (`codesign --sign -`) and zipped with `ditto -c -k --keepParent`. It is not notarized.
- The release job makes the notes: commit subjects since the previous `v*` tag (all of them for the first tag,
  merges left out), then a `sha256sum` line for every asset. `softprops/action-gh-release` publishes with the
  workflow's `GITHUB_TOKEN`; only that job has `contents: write`.

Every action is pinned to a full release tag: `actions/checkout@v7.0.1`, `Swatinem/rust-cache@v2.9.3`,
`actions/setup-python@v7.1.0`, `actions/setup-go@v7.1.0`, `actions/cache@v6.1.0` (and its `restore` and `save`),
`actions/upload-artifact@v7.0.2`, `actions/download-artifact@v8.0.2`, `softprops/action-gh-release@v3.1.0`.
`actionlint` 1.7.12 with shellcheck 0.11.0 reports nothing for either file.
