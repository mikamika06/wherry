# Sites: site store, keychain, FileZilla import, Site Manager

Everything here lives in `crates/wherry/src/sites/`:

| File | What it holds |
|---|---|
| `mod.rs` | `ImportReport`, `SiteManagerAction`, `auth_kinds(protocol)`, re-exports |
| `store.rs` | `SiteStore`: the site file, folders, secrets glue, warnings, `atomic_write` |
| `secrets.rs` | `SecretStore` trait, `KeyringSecretStore`, `MemorySecretStore`, `UnavailableSecretStore` |
| `folders.rs` | folder path helpers (`normalize`, `join`, `parent`, `reparent`, ...) |
| `filezilla.rs` | FileZilla 3 `sitemanager.xml` parser and import |
| `session.rs` | `ManagerSession`: the editable copy behind the Site Manager window, no egui |
| `window.rs` | `SiteManagerWindow`: the egui window that draws a `ManagerSession` |

The stubbed API is unchanged. Additions the GUI can use: `SiteStore::take_warnings`, `load_with`,
`in_memory_with`, `get`, `folders`, `add_folder`, `rename_folder`, `remove_folder`, `move_site`,
`is_session_only`, `has_cached_secret`, `secret_store_description`, `warn`;
`SiteManagerWindow::open_and_select(store, id)`, `session()`, `session_mut()`;
`ImportReport::{updated, ids, summary()}`; `sites::auth_kinds`; `sites::new_site_id`.

## Site file

- The caller picks the path (`SiteStore::load(path)`). Format: pretty JSON
  `{"version": 1, "folders": [...], "sites": [Site, ...]}`. A bare array of sites (the stub's format) still loads.
- `Site.secret` is never written: `save` clears it on every copy before serializing, and the
  `secrets_go_to_the_secret_store_and_never_to_disk` test greps the file for every secret it stored.
- Writes are atomic: a new temp file `.<name>.<random>.tmp` in the same directory (created with
  `create_new`, mode 0600 on Unix), write, `sync_all`, rename over the target, then fsync the directory.
  The temp file is removed if anything fails, so a crash leaves either the old or the new file.
- A file that is not valid JSON is renamed to `<name>.broken-<unix seconds>` and the store starts empty
  with a warning, so the user's data is never silently overwritten. A file that exists but cannot be read
  (permissions, a directory) blocks saving for the session: `save` returns an error instead of replacing it.
- Ids are 128 random bits from `getrandom` as 32 hex characters. Empty or duplicate ids in a loaded file
  are replaced.
- Folders are `/`-separated paths in `Site.folder` (`""` is the root, "My Sites"). Empty folders are kept
  in the file's `folders` list. A `/` typed inside one folder name is stored as U+2215 DIVISION SLASH so it
  does not split the path; U+2215 was picked over U+FF0F because egui's default font has a glyph for it.

## Secrets

- `SecretStore` is a small trait (`set`, `get`, `delete`, `describe`) so tests use `MemorySecretStore` and
  never touch a real keychain. `WHERRY_SECRET_STORE=memory` makes `SiteStore::load` use the memory store too.
- `KeyringSecretStore` uses keyring-core 1.1 with one store per OS: `apple-native-keyring-store` (feature
  `keychain`, the login keychain), `windows-native-keyring-store` (default features off, which drops
  `regex`), `zbus-secret-service-keyring-store` (feature `crypto-rust`) on Linux and the BSDs. This is the
  same set the `keyring` 4.2 crate enables by default (its `v1` feature), taken directly so features can
  be chosen per target. Service `Wherry`, account = site id. The platform store is created lazily on first
  use, so a session that never needs a password never talks to the keychain.
- `crypto-rust` rather than `rt-tokio-crypto-rust`: the store's README says the runtime variants are for
  callers inside an async runtime; the Site Manager calls from the UI thread, and the tokio variant needs
  a runtime context.
- Which sites have a secret: `Password` and `KeyFile` (the key passphrase). `upsert` stores a non-empty
  secret, deletes the stored one when the site moves to an auth kind without a secret, and keeps the
  stored one when the site comes in without a secret. `remove` deletes it. `with_secret` returns a clone
  with the secret filled in; if nothing is stored for a `Password` site it returns the clone with
  `AuthKind::Ask`, so the connect code asks.
- Keychain unavailable (no Secret Service on headless Linux, locked or refused keychain): the secret is
  kept in memory for this process only, the site is marked session-only and is written to disk as
  `AuthKind::Ask`, so the next run asks for the password. There is no plain-text fallback. The GUI gets a
  warning from `take_warnings()`: one "system keychain is not available" message per session, or one
  message per site for other keychain errors. Warning texts name the site, never the secret.

## FileZilla import

Every fact below was read from FileZilla 3 source files (facts only, no code copied; FileZilla is GPL)
through the GitHub mirror `Pharaoh2k/FileZilla-Themed-For-Windows` (a recent FileZilla 3 trunk) and the older mirror
`basvodde/filezilla` (2012) for the old enums:

| Fact | Source file |
|---|---|
| Protocol numbers 0 FTP, 1 SFTP, 2 HTTP, 3 FTPS (implicit), 4 FTPES, 5 HTTPS, 6 insecure FTP, 7 S3, 8 Storj, 9 WebDAV, 10 Azure File, 11 Azure Blob, 12 Swift, 13 Google Cloud, 14 Google Drive, 15 Dropbox, 16 OneDrive, 17 B2, 18 Box, 19 insecure WebDAV, 20 Rackspace, 21 Storj grant, 22 S3 SSO, 23 Google Cloud service account, 24 Cloudflare R2 | `src/include/server.h` (`ServerProtocol`) |
| Default ports and TLS per protocol (WebDAV 9 is HTTPS on 443, 19 is HTTP on 80) | `src/engine/server.cpp` |
| Logon types 0 anonymous, 1 normal, 2 ask, 3 interactive, 4 account, 5 key file, 6 profile, 7 Google ADC | `src/include/server.h` (`LogonType`) |
| `Type` holds server type + 1 ("historically 0 was DEFAULT") | `src/commonui/xmlfunctions.cpp`, `xml_file.cpp`; old enum in `basvodde/filezilla` `server.h` |
| `<Pass encoding="base64">` is base64 of UTF-8; `encoding="crypt"` with a `pubkey` attribute is encrypted with the master password; no attribute is plain text (old files); Pass is read only for logon types normal and account; `Account` element for logon type 4; `Keyfile` for key file | `src/commonui/xml_file.cpp` (`GetServer`), `xmlfunctions.cpp` (`SetServer`) |
| `PasvMode` is `MODE_PASSIVE`, `MODE_ACTIVE`, or anything else for the default | `xml_file.cpp` |
| Host must be non-empty and Port 1 to 65535, else the site is dropped; protocol numbers outside the enum are dropped | `xml_file.cpp` |
| Site name is the trimmed `Name` element, else the `Server` element's own text (old files); folder name is the folder element's first text node, trimmed, at most 255 characters; empty folder names are skipped | `src/commonui/site_manager.cpp` (`Load`, `ReadServerElement`) |
| `RemoteDir` format: `type+1 SP prefixlen [SP prefix] {SP seglen SP segment}`, root is `1 0`; lengths count `wchar_t` (UTF-16 units on Windows, code points elsewhere) | `src/engine/serverpath.cpp` (`GetSafePath`, `DoSetSafePath`) |
| S3 region and other extras are `<Parameter Name="region">` children | `xmlfunctions.cpp`, `server.cpp` (extra parameter list) |
| Settings directory: `$XDG_CONFIG_HOME/filezilla`, then `~/.config/filezilla`, then `~/.filezilla`; `%APPDATA%\FileZilla` on Windows | `src/commonui/fz_paths.cpp` |

Mapping decisions:

- Protocols: 0 and 6 map to `Protocol::Ftp` (Wherry's FTP upgrades to TLS when offered, as FileZilla's 0
  does), 1 `Sftp`, 3 `Ftps`, 4 `Ftpes`, 7 `S3`, 9 `WebDavs`, 19 `WebDav`.
  The other numbers (HTTP, HTTPS and the Pro cloud services) are skipped with "<name> is not supported by
  Wherry"; unknown numbers are skipped with their number.
- Logon types: 0 `Anonymous`, 1 and 4 `Password`, 2 and 3 `Ask`, 5 `KeyFile`; 6 (S3 credentials profile)
  and 7 (Google ADC) become `Ask` with a warning. The ACCT value of type 4 is not supported and gives a
  warning. If the result is not valid for the protocol (`auth_kinds`), it becomes `Ask`.
- Passwords go from the parser straight into the secret store through `upsert`; they never reach the site
  file. A `crypt` password is not imported: the site gets `Ask` and one warning lists all such sites. An
  unknown encoding, bad base64 or non-UTF-8 bytes also give `Ask` with a warning.
- `RemoteDir` decoding counts lengths in code points and falls back to UTF-16 units, so files written on
  Windows with characters outside the BMP still decode. The prefix (VMS/DOS drive) becomes the first path
  segment. A value that does not decode leaves the remote directory empty with a warning.
- Duplicates: same protocol, host (case-insensitive), effective port, user and name. A duplicate keeps its
  id and is updated in place; if the file only has a master-password-encrypted password and the existing
  site already has a stored secret, the stored secret and auth kind are kept. `imported` counts updated
  sites too; `updated` says how many of them existed.
- The file must be UTF-8 with root `<FileZilla3>` (a BOM is accepted, DTDs are allowed); anything else is an
  error, not a partial import. A file without `<Servers>` imports nothing with a warning.
- `filezilla_default_paths()` returns the existing ones of the paths in the table above.

## Site Manager window

- Layout follows FileZilla: the "Select entry" tree on the left under "My Sites", buttons New site, New
  folder, Rename, Delete, Duplicate, Import...; the editor on the right with General and Advanced tabs;
  Connect, OK, Cancel at the bottom.
- Editing happens on a `ManagerSession`, a copy of the sites and folders taken when the window opens.
  OK writes it to the store (upsert changed sites, delete removed ones, save), Cancel or the close button
  drops it. Typed passwords stay in the session until OK or Connect and then go to the secret store; an
  empty password field means "keep the stored one" and shows "(unchanged)". Duplicate copies the stored
  secret at commit time without reading it into the UI.
- Connect commits like OK, then returns `SiteManagerAction::Connect(store.with_secret(site))` and closes.
- Validation (host required, port 1 to 65535, key file required for SFTP key logon) runs before leaving a
  site, on OK and on Connect; the error is shown at the bottom and the window stays open.
- General tab fields: Protocol (`Protocol::ALL`), Host and Port (placeholder shows the default port), S3
  Region, URL style and "Use plain HTTP (no TLS)", FTP transfer mode (Passive/Active), Logon type limited to
  `auth_kinds(protocol)`, User (Access key ID for S3), Key file for SFTP, Password (Secret access key for S3,
  Passphrase for key files), Comments. Advanced tab: default local and remote directory.
- Tree: click selects, double-click connects, F2 or Rename edits the name inline (Enter or focus loss
  commits, Escape cancels), Delete or the Delete key asks first (a folder says how many sites it holds),
  sites can be dragged onto any folder or "My Sites", context menus on rows. Long names are cut with an
  ellipsis and shown whole on hover. Icons are painted shapes because the app has no emoji font.
- Import... opens a dialog listing `filezilla_default_paths()` with a path field (focused, Enter imports);
  it shows the summary, then warnings, then skipped sites, and merges the new sites into the open session.
- Every field is labelled for AccessKit (`labelled_by`), which the UI tests use to find widgets.
- Not covered: egui's default fonts have no CJK or emoji glyphs, so such names show as boxes until the app
  loads a fallback font (a GUI-wide decision).

## Tests

- `tests/sites_store.rs` (15), `tests/sites_filezilla.rs` (12), `tests/sites_window.rs` (15: 9 on
  `ManagerSession`, 6 driving the real window through `egui_kittest`: new site plus OK, Connect, validation,
  delete confirmation, the import dialog, drag and drop into a folder). All use `MemorySecretStore`.
- `tests/sites_keychain.rs` has one `#[ignore]` test against the real keychain under service `Wherry-test`:
  create, read, delete, then check it is gone. Run by hand with
  `cargo test -p wherry --test sites_keychain -- --ignored`.
- Fixtures in `tests/fixtures/filezilla/` were written for these tests: `sitemanager-full.xml` (three folder
  levels, every protocol number 0 to 24 and an unknown one, every logon type 0 to 7 and an unknown one,
  base64, crypt, plain, unknown-encoding and Unicode passwords, Unicode folder and site names, encoded remote
  paths, bad port, no host), `sitemanager-old.xml` (old style: names as element text, plain passwords),
  `sitemanager-broken.xml`, `not-filezilla.xml`, `no-servers.xml`.
- `examples/site_manager.rs` opens the window on an in-memory store: `--demo` seeds sites, `--import PATH`,
  `--select NAME`, `--advanced`, `--store PATH` (real site file and keychain), `--background` (macOS: do not
  take focus, for screenshots).

## Saved passwords without a system keychain

- On Linux and the BSDs the default store is `LayeredSecretStore`: the Secret Service when it answers,
  otherwise `FileSecretStore` once unlocked, otherwise the `SiteStore` session cache. macOS and Windows use
  the keychain alone, and `WHERRY_SECRET_STORE=memory` still wins.
- The file is `passwords.bin` next to `sites.json`, mode 0600, written with the same atomic write as the
  site list. Layout: `WHERRYPW`, version 1, Argon2id `m` (KiB), `t`, `p` as little-endian u32, 16-byte salt,
  24-byte XChaCha20-Poly1305 nonce, ciphertext of a JSON object account to secret. Everything before the
  ciphertext is authenticated. New files use m = 64 MiB, t = 3, p = 1; the nonce is new on every write.
- A failed authentication on unlock is reported as a wrong master password; a bad header is reported as a
  damaged file and the file is left as it is.
- The first password saved without a keychain and without a file asks for a master password. A file found
  at start-up asks to be unlocked. Secrets saved or deleted before the file is open are applied to it when
  it is created or unlocked.
- There is no master password reset: deleting `passwords.bin` starts over.

## Binary size of the keychain

Method: release profile of the workspace (`opt-level 3`, fat LTO, one codegen unit, stripped), example
`site_manager` built with `--store` support so `KeyringSecretStore` is linked, against a copy of the same
tree with the keyring crates removed and `KeyringSecretStore` replaced by a stub that always fails.
Sizes are of the stripped binaries.

| Platform | Without keychain | With keychain | Added |
|---|---|---|---|
| macOS arm64 (Keychain) | 5,755,744 | 5,809,808 | 54,064 bytes (53 KiB) |
| Linux x86_64, zbus Secret Service, `crypto-rust` (chosen) | 9,108,928 | 11,361,736 | 2,252,808 bytes (2.15 MiB) |
| Linux x86_64, libdbus Secret Service (`dbus-secret-service-keyring-store`, `crypto-rust`) | 9,108,928 | 9,726,224 | 617,296 bytes, plus a hard link to `libdbus-1.so.3` |
| Linux x86_64, zbus, if eframe's `accesskit` feature is turned on (it also uses zbus) | 11,975,656 | 12,961,224 | 985,568 bytes (0.94 MiB) |

On macOS the cost is small because the store calls Security.framework, which the binary already links.
On Linux the zbus store brings a pure-Rust D-Bus stack (zbus, zvariant, async-io, AES/HKDF for the
session), 67 more crates in the dependency tree. The libdbus store is 1.6 MB smaller but links the system
libdbus and needs `libdbus-1-dev` to build, which breaks the rule in the top DESIGN.md that the binary is
pure Rust and links only GL, X11 or Wayland on Linux; so zbus stays. No OpenSSL and no aws-lc on any
target (`cargo tree -i openssl-sys` and `-i aws-lc-rs` find nothing).

## Verified

- macOS: all `sites_*` tests; the keychain smoke test once (item created, read, deleted; `security
  find-generic-password -s Wherry-test` finds nothing before or after); the example captured with
  `screencapture -l <window id>`.
- Linux: all `sites_*` tests; clippy clean for this code; the keychain smoke test once inside a
  throwaway `dbus-run-session` with gnome-keyring and a temporary HOME (passes; without a session bus the
  store reports `Unsupported` and the store falls back to session memory); screenshots under Xvfb of every
  editor variant, inline rename, delete confirmation and the import dialog driven by xdotool.
- Windows: the `sites_*` tests pass as x86_64-pc-windows-gnu binaries under wine (see the test kit notes); the
  Credential Manager path has not run on a real Windows machine.

# Window: panes, queue, dialogs, drag and drop

Everything in `crates/wherry/src/` outside `sites/` and `connect.rs`. The window is eframe 0.38 with the glow
renderer and egui_extras tables.

| File | What it holds |
|---|---|
| `main.rs` | arguments, `NativeOptions` (window size, minimum 760x480, icon, app id `wherry`), `eframe::run_native` |
| `app.rs` | `WherryApp`: state, the message pump, connect/disconnect, enqueue, settings, prompt and dialog queues |
| `ui.rs` | menu bar, toolbar, quickconnect bar, panel layout and splitters, status bar, global keys |
| `pane.rs` | one Local or Remote pane: path field with history, lazy tree, file table, context menus, drag sources and drop zones |
| `queue.rs` | queue tabs, columns, progress cells, context menu, grouping by server |
| `dialogs.rs` | modal dialogs: host key, certificate, secret, overwrite, error, delete, mkdir, rename, chmod, settings, about, import |
| `logview.rs` | message log: incremental pull, colours, selection, copy, clear |
| `browse.rs` | `Browser`: the remote browsing connection on the tokio runtime, ops, cancel, reconnect |
| `localfs.rs` | local listing and file operations off the UI thread |
| `prompt.rs` | `GuiPrompter`: `wherry_core::Prompter` for the window |
| `model.rs` | pure logic: rows, natural sort, selection, drop target resolution, transfer request building |
| `fmt.rs` | sizes, dates, speeds, ETA, octal modes, summaries |
| `settings.rs` | `settings.json`: transfer options, view toggles, quickconnect history, last local folder |
| `icons.rs`, `theme.rs` | toolbar, file and app icons painted with egui shapes; colours derived from the current visuals |
| `args.rs`, `bench.rs`, `dev.rs` | command line, start-up timing, the local test connector |

## Threads and messages

- One multi-thread tokio runtime (2 to 8 workers) is created by the app. The UI thread never awaits.
- Workers talk to the UI through one `std::sync::mpsc` channel of `AppMsg` (`Browse`, `Local`, `Prompt`).
  Every send also calls `request_repaint`, so the window sleeps while nothing happens and wakes for each event.
  The message log and the engine have notify hooks that ask for a repaint at most every 60 to 80 ms.
- The queue is drawn from `Engine::snapshot_shared()`, fetched only when `Engine::version()` changed. The
  snapshot limit is 1000 jobs per list (`SNAPSHOT_LIMIT`); tab titles and the status bar use the full
  `queued_count`, `failed_count`, `successful_count`, and a note "showing the first 1,000 of N" appears
  when a list is cut. "Stop and remove all" raises the limit once to collect every queued id, then restores it.
- The Status cell of a running file reads "Checking SHA-256..." between the last byte and the end of the check
  (`JobView::checking`, set by the worker when checksums are on and the backend has one). Before this the row sat at
  100 % with a stale speed for the second or so the check takes on a large file.
- Settings changes go to the running engine through `Engine::set_config`, so nothing is rebuilt and running
  jobs are not touched.

## Browsing connection

- The remote pane uses its own connection (`Browser`), separate from the engine's transfer connections, like
  FileZilla. Each connect gets a session number; events of an old session are dropped, so switching sites
  while a connect is still running is safe.
- Ops run one at a time. Cancel (toolbar, Server > Cancel) bumps an epoch: the running op is cancelled through
  a `watch`-based token (`browse::Cancel`, written here because tokio-util left the workspace) and queued
  ops from before the cancel return "Cancelled".
- When an op fails with an error that needs a new connection, the backend is dropped and the pane shows
  "Connection lost"; the next action reconnects first (`reconnects_on_next_action_after_drop`).
- Delete uses `wherry_core::remove_recursive` for folders. After an op the affected folders are listed again.

## Prompts

- `GuiPrompter` sends a `PromptRequest` with a oneshot sender to the UI and awaits the answer. A dropped
  dialog answers Reject or None.
- Prompts are serialised by an async mutex. Answers are remembered for 5 seconds by host, port and
  fingerprint, so the browse connection and several engine connections that hit the same unknown key at
  once produce one dialog (`concurrent_identical_prompts_ask_once`). Accepted keys and certificates are put
  into the session trust of the `TrustStore`; "Always" is written by the backend to Wherry's `known_hosts` or
  `trusted_certs.json`.
- Passwords typed into the secret dialog are cached in memory per site and prompt text, never written; a
  failed login forgets them so the next attempt asks again. Quickconnect history keeps protocol, host, port
  and user only (`history_has_no_password`). The log never prints a secret.

## Layout

- Panels are proportional (`ui::Split`): each splitter keeps a fraction of the available space. When the
  window size changes the panel is set to the fraction, and the fraction is learned again only while the
  user drags a splitter. Without this, egui keeps absolute sizes, so a window made small and large again left
  the lists crushed. Limits: queue 70 px to 45 % of the height, log 36 px to 35 %, each side at least 240 px.
- The file tables sit in a horizontal scroll area; the last column takes the remainder. Narrow windows scroll
  instead of squeezing every column to nothing.
- Keyboard focus belongs to the pane, log or queue that was clicked last. While a modal dialog is open no
  list reacts to keys, so Enter in a dialog cannot also start a transfer.

## Transfers from the window

- Double-click on a file, Upload/Download, Enter, and drops start the queue. "Add to queue" only adds; if the
  engine is idle it is paused first, so the jobs wait for Process queue, as in FileZilla.
- Drag and drop: rows and tree folders are drag sources (egui `DragAndDrop` payload with the side and items).
  Each pane registers drop zones (folder rows, tree folders, the list background) every frame; `resolve_drop`
  takes only zones on the other side and prefers a folder row or tree folder over the list background. The preview
  label says "Upload 4 items" or "Download css" and the target is highlighted. Files dropped from the OS anywhere
  on the remote side are uploaded to the remote folder under the pointer, or to the current remote folder.
- Conflicts: the overwrite dialog answers the engine's `WaitingForAnswer` jobs; "Always use this action" sets
  `apply_to_all`, and the engine applies it to later conflicts in the batch.

## Dependencies added for the window

- `eframe` 0.38 with `default_fonts`, `glow`, `x11`, `wayland`, `clipboard` only: no wgpu, no persistence,
  no accesskit. `egui_extras` 0.38 without default features, for `TableBuilder`.
- `image` 0.25 is in the tree only through eframe's clipboard (arboard): `png` on Linux, plus `bmp` and
  `tiff` through arboard's macOS path. No image files are loaded by Wherry; every icon is drawn with shapes
  and the window icon is rendered into RGBA at start.
- `libc` (Unix): local time for the "Last modified" column (`localtime_r`, so dates follow the user's time
  zone without a date crate) and the process start time for `WHERRY_BENCH`. `windows-sys` with
  `Win32_System_Time` (Windows): the same local time conversion. chrono or time with tz data would add more
  than both together.
- `serde`, `serde_json`, `tokio`, `async-trait`: already in the workspace.
- No native file dialog crate: the import dialog offers `filezilla_default_paths()` and a path field.
- No tokio-util: the cancel token above is 20 lines on `tokio::sync::watch`.

## Test switch

`WHERRY_DEV_LOCAL_ROOT=<dir>` replaces the connector by `dev::DevLocalConnector`, which opens a
`LocalBackend` rooted at `<dir>` for any site. Host names starting with `hostkey`, `changed`, `cert`, `secret`
and `fail` make it raise the real prompts (new and changed host key, certificate, password) or a login error,
so every dialog can be driven under Xvfb without servers. It is not reachable from the window.

## Start-up time

`WHERRY_BENCH=1` prints `first_frame_ms` once, on the second frame (the first frame that was really
presented), measured from process start: on Linux from `/proc/self/stat` field 22 and `/proc/uptime`, on
macOS from `proc_pidinfo`; on Windows the start is not read and the time counts from `main`
(`since=main`). `main_entered_ms` shows how much of it was before `main`.

Measured 22.12.2026 with release builds, five starts on Linux and three on the Mac, each app quit by PID:

- Linux under Xvfb (software GL, llvmpipe): 129, 135, 135, 141, 126 ms; `main` entered after 0 to 9 ms.
- MacBook (aarch64): 210 ms on the first start after the build, then 147 and 145 ms; `main` after 4 to 10 ms.

The debug build (dependencies at opt-level 2) starts in 170 to 220 ms on both.

These are the app's own view, measured on idle machines before the site store and the backends were merged. The
numbers in the README come from outside the process (from `exec` until the window system reports the window on screen),
with the final build, on machines under load, side by side with FileZilla; the method is in the top-level `DESIGN.md`,
section 5.

## Threads

The tokio runtime has 2 to 8 workers named `wherry-io` (the machine's parallelism, clamped); its blocking pool uses the
same name. On the 128-core Linux machine under Xvfb, an idle connected window had 75 threads on 23.12.2026: 8
`wherry-io`, 1 `wherry:disk`, 32 `llvmpipe-N` (Mesa's software OpenGL) and 34 unnamed threads parked in `futex_wait`.
Started with `LP_NUM_THREADS=2` (llvmpipe's thread count), a fresh window had 17: 10 `wherry-io`, 1 `wherry:disk`, 2
`llvmpipe-N` and 4 unnamed. So about 60 of the 75 come from Mesa's software renderer, which a machine with a hardware
OpenGL driver does not load.

## Binary size

Release builds (`cargo build -p wherry --release`: `opt-level = "s"`, fat LTO, one codegen unit, stripped), 23.12.2026:
Linux x86-64 15,205,616 bytes, macOS aarch64 10,420,592 bytes, Windows x86-64 (`x86_64-pc-windows-gnu`) 11,398,144 bytes.
On 22.12.2026, before the master-password file (`argon2`, `chacha20poly1305`), tabs and filters: 14,879,608, 10,104,672
and 11,031,040 bytes.

`opt-level = "s"` replaced `3` after measuring on Linux: 20,159,472 bytes with `3`, 14,870,776 with `s`, 13,984,376 with
`z`, 18,062,320 with `3` and `panic = "abort"`, 13,283,192 with `s` and `panic = "abort"`. The SFTP benchmark
(`wherry-sftp/tests/bench.rs`, 1 GiB, best of 3, download/upload MB/s) gave 816/885 with `s` and 553/751 with `3` on a
loaded shared machine, so `s` costs no measurable speed (the ciphers are ring's assembly either way). `panic = "abort"`
was not taken: a panic in a protocol parser, which a hostile server could trigger, would end the whole window instead of
one connection's task.

`cargo bloat --release --crates` on an unstripped `opt-level = 3` build before the size work (14.6 MiB of code in a 26.5 MiB
file; the rest is read-only data such as the egui fonts, and symbols):

| Part | Code |
|---|---|
| std | 2.1 MiB |
| egui, epaint, eframe | 1.3 MiB |
| egui 0.38 text stack: harfrust, vello_cpu, read_fonts, skrifa, fearless_simd | 1.6 MiB |
| winit, wayland_client | 1.0 MiB |
| wherry_app (this crate: window and site store) | 0.95 MiB |
| keychain: zbus, zvariant, secret_service | 1.1 MiB |
| SFTP: russh, ssh_key, crypto_bigint, aes | 0.9 MiB |
| TLS and HTTP: rustls, ring, h2, reqwest, hyper_util | 1.0 MiB |
| wherry_sftp, wherry_xfer, wherry_s3, wherry_dav | 0.7 MiB |
| 203 smaller crates | 3.4 MiB |

The window itself costs about 4 MiB of code. The text stack comes with egui 0.38 and cannot be turned
off; dropping the `wayland` feature would save about 0.5 MiB and break native Wayland sessions, so it stays.

## Tests and checks

Unit tests in the modules (42): sorting (`sort_dirs_first_and_natural`, `sort_toggle`, `types`), selection
(`selection_click_ctrl_shift`, `selection_keyboard_and_press`), drop targets (`drop_resolution`), request
building (`requests`, `path_keys`, `summary`), formatting (`sizes`, `dates`, `summaries`, `octal`), prompt
bridging (`host_key_round_trip_and_session_cache`, `dropped_dialog_rejects`,
`concurrent_identical_prompts_ask_once`, `certificate_accept_once_is_trusted_for_session`,
`secrets_are_cached_until_forgotten`), the browse worker on a local backend (`connect_list_and_operations`,
`reconnects_on_next_action_after_drop`, `connect_failure_and_switching_sites`, `cancel_current_operation`,
`cancel_token_wakes_waiters`, `affected_dirs`), the test connector (`dev_connector_prompts_and_lists`), queue
labels (`labels_use_full_counts`, `status_texts`, `grouping_by_server`), settings
(`round_trip_and_history`, `history_has_no_password`, `config_dir_override`), the log
(`pulls_incrementally_and_formats`, `control_characters_become_spaces`), dialogs (`rename_suggestions`,
`secret_titles_follow_the_prompt`), icons, arguments and the bench.

`tests/gui_browse_sftp.rs` runs the browse worker and `GuiPrompter` against the asyncssh SFTP server of the
test kit: host key and password prompts are answered through the prompt channel, then list, mkdir, rename,
chmod 640, recursive delete, a failing listing and disconnect are checked on disk
(`browse_real_sftp_with_gui_prompts`); a wrong password must come back as an authentication failure
(`wrong_password_is_reported_as_an_auth_failure`). It needs `scripts/test-env/gui.sh` (which runs
`scripts/test-env/sftp.sh`) and fails without it.

The window was driven under Xvfb on Linux with xdotool and checked on screenshots: every menu, the
toolbar, quickconnect with URLs and history, the host key (new and changed), certificate, password,
overwrite (with Rename and Always), error, delete, mkdir, rename, chmod, settings, about and import
dialogs, the Site Manager with imported sites and Connect from it, sorting, multi-select, keyboard
navigation, drag and drop between panes and onto tree folders, the queue tabs and context menu, the
log selection and copy (read back with xclip), splitters after resizing, and the smallest window size.
Real servers on 127.0.0.1: SFTP through the asyncssh test server (password prompt, "Always trust"
written to `known_hosts`, a 600 MiB download at 187 MiB/s with progress, byte-identical with `cmp`, and
the same server again as a Site Manager entry with a session-only password); explicit FTPS through the
pyftpdlib test server (the certificate dialog with subject, issuer, validity, fingerprint and reason, one
prompt for the browse and the transfer connection together, TLS 1.3, upload with the modification time
kept); S3 through MinIO (Access key ID and Secret key labels, "Enter secret key" prompt, bucket and prefix
listing, upload with "MD5 verified"); and a 3000-file upload through the engine with the capped queue list.
No password or key appeared in the log, `settings.json` or `transfers.log` (checked with grep).

Not verified: files dropped from the OS (Xvfb has no drag source), the dark theme (no desktop theme under
Xvfb, so the window falls back to light), Windows beyond `cargo check --target x86_64-pc-windows-gnu`, and
WebDAV through the window (it goes through the same `ProtocolConnector` and engine, which have their own
tests).
