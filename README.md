# Wherry, a FileZilla alternative for SFTP, FTP, S3 and WebDAV

**FileZilla, rebuilt in Rust: uploads a 600-file website over SFTP 3.8 times faster. S3 and WebDAV included, free, in one 15 MB file.** Wherry is a two-pane file transfer client for Linux, macOS and Windows, so it is also a WinSCP-style client on a Mac or a Linux desktop, where WinSCP does not run.

![Wherry and FileZilla download the same 268 MB file over SFTP, started together on a link with a 100 ms round trip. Wherry finishes in 5.5 seconds, FileZilla in 9.0 seconds.](docs/race.gif)

<sub>Real time, not sped up. Both apps on one screen with default settings, downloading the same file from the same
OpenSSH server through a link with a 100 ms round trip.</sub>

| Same machine, same OpenSSH server, default settings | Wherry | FileZilla 3.66.5 |
|---|---|---|
| Upload a website: 600 files in 613 folders, 105 MB, 100 ms round trip | **154 s** | 591 s |
| Download a website of the same shape, 91 MB, 100 ms round trip | **95 s** | 676 s |
| Download one 268 MB file, 100 ms round trip | **76 MB/s** | 38 MB/s |
| Upload one 268 MB file, 100 ms round trip | 20 MB/s | 20 MB/s |
| Upload one 1.07 GB file over loopback | **705 MB/s** | 355 MB/s |
| Download one 1.07 GB file over loopback | **686 MB/s** | 503 MB/s |
| What you install on Linux | one 15.2 MB file | 8 packages, 38.7 MB, on top of GTK 3 |

<sub>Medians of 2 to 5 runs on one Linux machine. The defaults differ: Wherry moves 4 files at a time and checks each
with SHA-256, FileZilla moves 2 and does not check. Set to 2 at a time, Wherry took 308 s for the website upload and
204 s for the download. Both single-file uploads over 100 ms stop at the 20 MB/s that OpenSSH's 2 MiB window allows.
Method and every run: [DESIGN.md](DESIGN.md#5-measured-against-filezilla).</sub>

## Try it

- **Linux x86_64:** `curl -L https://github.com/mikamika06/wherry/releases/latest/download/wherry-linux-x86_64.tar.gz | tar xz && ./wherry-linux-x86_64/wherry sftp://you@your-server`
  (or the [.deb](https://github.com/mikamika06/wherry/releases/latest/download/wherry-linux-x86_64.deb); `./wherry-linux-x86_64/install.sh` adds a menu entry)
- **macOS:** [Apple silicon](https://github.com/mikamika06/wherry/releases/latest/download/Wherry-macos-arm64.zip) or [Intel](https://github.com/mikamika06/wherry/releases/latest/download/Wherry-macos-x86_64.zip). Unzip, move `Wherry.app` to Applications, then clear the download flag once, because the app is not notarized: `xattr -d com.apple.quarantine /Applications/Wherry.app`
- **Windows x64:** [wherry-windows-x86_64.zip](https://github.com/mikamika06/wherry/releases/latest/download/wherry-windows-x86_64.zip). Unzip and run `wherry.exe`.
- **From source** (Rust 1.95 or newer): `cargo install --locked --git https://github.com/mikamika06/wherry wherry`

Already use FileZilla? On first start Wherry finds its `sitemanager.xml` and offers to bring your sites over, folders included.

## What a FileZilla user will find

![Wherry connected to two servers in two tabs, with directory comparison on: about.html exists only on the server and is marked](docs/main-window.png)

- **The same window:** local and remote panes with folder trees, the quickconnect bar, the message log and the queue with its Queued, Failed and Successful tabs. Menus show their shortcuts.
- **Tabs** for several servers at once (Ctrl+T, Ctrl+W, Ctrl+Tab; Cmd on a Mac).
- **View/Edit:** open a remote file in your editor and Wherry uploads it each time you save.
- **Directory comparison** by size or date, **synchronized browsing**, **filename filters**, and speed limits for each direction.
- **When a file already exists:** overwrite, overwrite if newer, overwrite if the size differs, resume, rename or skip, once or for the rest of the queue.
- **Checks its work:** each file is verified by SHA-256 when the server allows it, or by size when it doesn't. Broken connections resume where the protocol allows instead of starting over.
- **Protocols:**
  - SFTP with passwords, keyboard-interactive, OpenSSH and PEM keys, and ssh-agent; host keys are checked against `known_hosts`;
  - FTP and FTPS, explicit and implicit TLS, passive and active;
  - S3 and S3-compatible stores (endpoint, region, path or virtual-host style), with multipart uploads that resume;
  - WebDAV over HTTP and HTTPS, Basic and Digest.
- **Site Manager** with folders. Passwords go to the macOS Keychain, the Windows Credential Manager or the Secret Service. On Linux without a keyring they go to a file locked with a master password, never into the site file.

## Why not FileZilla, Cyberduck or WinSCP?

FileZilla sells S3 and WebDAV as FileZilla Pro. Cyberduck is free and does S3 and WebDAV, but on Linux it has only
its command line. WinSCP runs only on Windows. Wherry is one free file with all four protocols on Linux, macOS and Windows: no bundled offers, no sponsored
update screens and no paid tier.

## Not yet

- PuTTY `.ppk` keys (convert them with `puttygen key.ppk -O private-openssh`).
- Bookmarks, remote search, proxies, FXP and translations.
- Dragging files out of the window into Finder or Explorer (dragging in works).
- Signed builds: the macOS app is signed ad hoc and the Windows build is unsigned, so SmartScreen will warn.
- Tested against OpenSSH, vsftpd, pyftpdlib, MinIO, rclone and wsgidav. Other servers have their quirks; please open an issue when one misbehaves.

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
