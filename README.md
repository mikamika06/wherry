# Wherry

**FileZilla, rebuilt in Rust: SFTP, FTP, S3 and WebDAV in one binary under 15 MB. No installer offers, no Pro tier.**

![Wherry connects to a server over SFTP, a folder is dragged across, the queue fills and empties, then an S3 bucket opens in the same window](docs/demo.gif)

## Install

- **Linux x86_64:** `curl -L https://github.com/mikamika06/wherry/releases/latest/download/wherry-linux-x86_64.tar.gz | tar xz && ./wherry-linux-x86_64/wherry`
- **macOS:** download [Apple silicon](https://github.com/mikamika06/wherry/releases/latest/download/Wherry-macos-arm64.zip) or [Intel](https://github.com/mikamika06/wherry/releases/latest/download/Wherry-macos-x86_64.zip), unzip, and move `Wherry.app` to Applications. The app is not notarized, so clear the download flag once: `xattr -d com.apple.quarantine /Applications/Wherry.app`
- **Windows x64:** download [wherry-windows-x86_64.zip](https://github.com/mikamika06/wherry/releases/latest/download/wherry-windows-x86_64.zip), unzip, and run `wherry-windows-x86_64\wherry.exe`.
- **From source** (Rust 1.95 or newer): `cargo install --locked --git https://github.com/mikamika06/wherry wherry`

## Why

S3 and WebDAV come in the same free download as SFTP, FTP and FTPS. FileZilla sells those two protocols as FileZilla
Pro. Wherry has no bundled offers, no sponsored update screens and no paid tier.

Measured on 22.12.2026; how is described in [DESIGN.md](DESIGN.md#5-measured-against-filezilla):

- **One file, nothing else to install:** 14.9 MB on Linux, 10.1 MB on macOS and 11.0 MB on Windows. FileZilla 3.72.1 for macOS is a 42.8 MB app, and FileZilla on Ubuntu 24.04 installs 8 packages, 38.7 MB, on top of GTK.
- **Opens fast:** its window is on screen in 248 ms on Linux, where FileZilla takes 340 ms (median of 5 warm starts). On a busy Mac the two take 645 ms and 1,127 ms (median of 11).
- **Fast SFTP that checks its work:** on Linux, a 1 GiB upload over loopback runs at 735 MB/s against 407 MB/s for FileZilla. Downloads are level at 710 against 680 MB/s (medians of 3 runs). Wherry then verifies each file by SHA-256 when the server allows it, or by size when it doesn't.
- **Survives broken connections:** the tests cut the connection twice in the middle of uploading and downloading trees of up to 1,203 files, over SFTP, S3, WebDAV and FTPS. Every file arrives byte-identical, and interrupted files resume where the protocol allows instead of starting over.

## What it does

- Local and remote panes, each with a folder tree and a file list. Columns sort, and files drag between the panes or in from the file manager.
- A quickconnect bar that takes URLs (`sftp://`, `ftp://`, `ftpes://`, `ftps://`, `s3://`, `dav://`, `davs://`) and remembers them, plus a message log.
- **Queue:** Queued, Failed and Successful tabs; 4 parallel transfers by default; recursive folders; speed and ETA; pause, retry and a transfer log file.
- **When a file already exists:** overwrite, overwrite if newer, overwrite if the size differs, resume, rename or skip, once or for the rest of the queue.
- **SFTP:**
  - password, keyboard-interactive, OpenSSH and PEM key files, and ssh-agent;
  - host keys are checked against `known_hosts`, with a prompt when a key is new or has changed.
- **FTP and FTPS:** explicit and implicit TLS, passive and active mode, TLS session reuse for data connections.
- **S3 and S3-compatible stores:** endpoint, region, and path-style or virtual-host addressing. Multipart uploads resume after a break.
- **WebDAV** over HTTP and HTTPS, with Basic and Digest authentication.
- **Site Manager:**
  - sites in folders, and import of FileZilla's `sitemanager.xml`;
  - passwords go to the macOS Keychain, the Windows Credential Manager or the Secret Service on Linux, never into the site file.

| Site Manager | Queue during a transfer |
|---|---|
| ![Site Manager](docs/site-manager.png) | ![Queue](docs/queue.png) |

## Build and test

```sh
cargo build --release -p wherry
bash scripts/test-env.sh
cargo test --workspace
```

`scripts/test-env.sh` installs the local test servers into `.test-env/`: pyftpdlib with TLS, asyncssh, wsgidav, rclone and
MinIO. The tests also use the system's OpenSSH `sshd`. Every server listens on 127.0.0.1 only. The design notes are
in [DESIGN.md](DESIGN.md) and in each crate's `DESIGN.md`.

## Not affiliated

Wherry is not affiliated with FileZilla or Tim Kosse. FileZilla is a registered trademark of Tim Kosse. It is named
here only for comparison. Wherry contains no FileZilla code or assets.

## License

MIT or Apache-2.0, at your option.
