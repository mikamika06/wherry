# wherry-xfer: the transfer engine

The engine takes `TransferRequest`s from the GUI, runs them on a small pool of connections per site and reports
everything through `QueueSnapshot`. It depends only on `wherry-core`. All public types are in `src/api.rs`; the
methods are on `Engine` in `src/engine.rs`.

## 1. Modules

| File | What it holds |
|---|---|
| `api.rs` | The public contract shared with the GUI |
| `engine.rs` | `Engine` (public methods) and `Inner`: the state lock, `with_state`, side effects, notification, idle watch |
| `state.rs` | `State`, `Job`, `DirAgg`, `Pool`: every state transition (schedule, finish, retry, cancel, remove) and the snapshot builder |
| `worker.rs` | One file job: connect, conflict check, transfer, verification, mtime, retries; the `Slot` guard |
| `scan.rs` | Directory jobs: remote walk (download) and local walk (upload), symlink handling, child job creation |
| `pool.rs` | Connection pool per site, the `Conn` guard, the directory cache (`ensure_dir`) |
| `conflict.rs` | The decision table for the conflict actions and the `name (n).ext` rule |
| `speed.rs` | The 100 ms ticker: speed samples, idle-connection reaping, progress notifications |
| `limit.rs` | Speed limits: the shared `Limiter` per direction and the `Throttled` reader and writer around each transfer |
| `tlog.rs` | The transfer log file (tab-separated) and the ISO time format |

## 2. Concurrency model

- One `std::sync::Mutex<State>`. Every change goes through `Inner::with_state(|state, fx| ...)`. The closure only
  mutates memory and records side effects in `Fx` (log lines, transfer-log lines, connections to close, tasks to
  abort, jobs to spawn, "changed", "wake the ticker"). After the lock is released, `apply` performs them. So the
  notify callback, `Log::push` (which calls the GUI's log callback) and `tokio::spawn` never run under the lock,
  and the GUI may call back into the engine from its callbacks.
- At the end of every `with_state` the scheduler runs: while not paused and `running < parallel`, it pops the
  lowest job id from `pending` (a `BTreeSet`, so FIFO by enqueue order), bumps the job's `epoch`, marks it
  `Connecting` (file) or `Scanning` (directory) and records a spawn. Tasks are spawned after the lock is released;
  their abort handles are stored in a second short lock section (if the job was cancelled in between, the handle
  is aborted at once).
- Each running task owns a `Slot` guard. Its `Drop` decrements `running` (also when the task is aborted or
  panics) and, if the job is still current and not finished, marks it Failed ("transfer task stopped
  unexpectedly"). `epoch` makes stale tasks harmless: every state update from a task checks `(id, epoch)`, and
  `finish`, `cancel` and every new run bump the epoch.
- `wait_idle` uses a `tokio::sync::watch<bool>`. It turns false inside the lock as soon as a job is unfinished. It
  turns true only after the side effects of the update that finished the last job are applied (log lines, closed
  connections), checked again under the lock, so a caller that wakes on idle always finds the final log line. The
  old order (true inside the lock, effects after) let `non_retryable_error_fails_at_once` miss "File transfer
  failed" when the machine was busy.

## 3. Connection pool

- Key: `(protocol, lower-cased host, effective port, user)`. Each key has a `Pool`: idle connections (with the
  time they became idle), the number of open connections (idle + in use + being connected), the connection
  numbers in use, and the directory caches.
- `acquire`: take the most recently idle connection; else, if `open < parallel`, reserve a slot and call
  `connector.connect(&site, &ctx.with_source("transfer N"))`, where N is the smallest free number for that site
  (so log sources stay "transfer 1".."transfer parallel"); else wait on the pool's `Notify` (with a 250 ms timeout
  as a safety net). The reservation is a `Conn` guard, so an aborted or failed connect gives the slot back.
- A healthy connection goes back to the idle list after each job (reused by the next job). It is dropped, not
  pooled, after any error with `needs_new_connection()`, when its job is cancelled (the future is aborted and the
  backend dropped), and when `set_mtime` failed with a connection-level error.
- Closing: idle connections are closed (`Backend::close`, 5 s timeout, in a spawned task) after the idle timeout
  (30 s, `set_idle_timeout` changes it) by the ticker, immediately when the engine goes idle (no unfinished job),
  and when `parallel` is lowered (idle ones above the new limit). A connection released while `open > parallel`
  is closed instead of pooled.
- Limit: `open` per site never exceeds `parallel`. When `parallel` is lowered while more connections are in use,
  the running jobs finish on their connections and those are closed on release; no new connection is made until
  the site is below the new limit. Measured in the tests with a counting backend wrapper (see section 11).
- A reused idle connection may have been closed by the server. If the first operation on a connection taken
  from the idle list fails with a connection-level error, the job reconnects once without counting an attempt.

## 4. Directory jobs

- A directory request becomes one job with `is_dir = true`. Its task walks the tree:
  - download: breadth-first over the remote tree, in batches: up to 32 directories of the same breadth-first queue
    go to `Backend::list_many` at once. SFTP sends those listings as one pipelined burst on the scan's connection
    (32 in flight); the other backends list them one by one (the trait's default). Every local directory (including
    empty ones) is created with `create_dir_all` before its files are queued. A batch whose results include an
    error that needs a new connection or is retryable is retried whole; other errors are per directory. A tree of
    600 files in 613 folders over a 100 ms round trip went from 246.7 s to about 95 s with this, because the scan
    no longer spends four round trips per folder one after the other while the transfer connections wait;
  - upload: `std::fs` in `spawn_blocking`, sending one batch per directory over a channel; the async side creates
    each remote directory through the cached `ensure_dir`, then queues that directory's files.
- Child file jobs get `parent = Some(dir job id)` and new ids, so they join the queue behind everything enqueued
  before them (FIFO by enqueue order). They are added per directory listing, so transfers start while the scan
  continues. Subdirectories are not jobs; only files are.
- How the directory job shows in the queue: it is a row in `queued` with state `Scanning` while the walk runs,
  then `Running` while children remain; its `size` is the sum of the children's sizes found so far, `transferred`
  is the bytes of finished children plus the live bytes of running children, `speed_bps` is the sum of the running
  children's speeds, and `eta_secs` follows from those. When the scan is complete and every child is finished it
  moves to `successful` as `Done`, or to `failed` as `Failed` with an error such as
  `3 of 2100 files failed; 1 entries could not be read`. Skipped children count as success. The scan itself holds
  a worker slot (and a connection) only while it walks; a directory waiting for its children holds nothing.
- Errors while scanning: a root that cannot be listed or created fails the directory job (`scan failed: ...`);
  a subdirectory that cannot be read is logged, counted and skipped, and the directory job ends Failed after its
  other children finish. Listing errors are retried with the same retry rules as files.
- `retry(dir)` re-queues the failed and cancelled children. If the scan did not complete (cancelled while
  scanning, or it had errors), the directory is scanned again and files that already have a child job are not
  added twice. `cancel(dir)` cancels the directory job first and then every unfinished child.
- Names a server returns as `.`, `..`, empty, or containing `/` are ignored, so a listing cannot write outside
  the target directory.

### Symbolic links

- Symlinked files are followed (their target's bytes are transferred under the link's name).
- Symlinked directories are followed with a visited set of real paths, in two phases: all ordinary directories of
  the tree are walked first, then the symlinked ones. A directory whose real path was already walked is skipped
  with a log line, so a link loop ends at once and a link to a directory inside the same tree does not copy it
  twice; the real directory is always the one that gets copied. A link to a directory outside the tree is
  copied under the link's name.
- Local real paths come from `std::fs::canonicalize` (the root once, then `parent_real/name` for ordinary
  directories). Remote real paths are computed from `Entry.link_target` resolved against the parent's real path;
  when a server gives no target, the link's own path is used and a chain of at most 32 nested symlinked
  directories is followed.

### Remote directory cache

`ensure_dir` keeps, per site, the set of directories known to exist and the set of directories this engine
created in the current queue run. It stats only path prefixes not in the cache, and after it creates a directory
it creates the children below it without a stat. Uploading the 2,100-file test tree issues exactly one `mkdir`
per directory (152) and one `stat` for the root; the only other `stat` calls are the size checks after each
file (2,101 in total). An upload whose target directory was created by the engine in
this run skips the target `stat` for the conflict check (nothing can be there yet); a second job writing the
same target name in that run still gets the stat. Both caches are cleared when the queue empties, so changes made
through the browse connection between queue runs are seen.

## 5. Conflicts

- Before each file transfer the target is checked: local `metadata` for downloads, remote `stat` for uploads.
  A target that is a directory fails the job (`AlreadyExists`, not retried).
- Policy: the request's `conflict`, else the queue-wide answer from an earlier "apply to all", else
  `config.default_conflict`. A request whose `conflict` is `Some(Ask)` is treated like `None` once an
  "apply to all" answer exists; otherwise clicking "apply to all" would leave the rest of a dragged batch asking.
- `Ask`: the job becomes `WaitingForAnswer`, gives back its worker slot and its connection, and its prompt joins a
  FIFO. `snapshot().conflict` shows the oldest prompt; other jobs keep running. `answer_conflict` re-queues the
  job with the chosen action (it keeps its queue position, since the queue is ordered by id). With
  `apply_to_all`, the action becomes the queue-wide policy and every other waiting prompt of a job without its own
  non-Ask policy is resolved with it. The queue-wide policy is forgotten when the queue empties.
- Actions:
  - `Overwrite`: transfer from byte 0.
  - `OverwriteIfNewer`: skip when both modification times are known and the source is not newer
    (`source <= target`); when either time is unknown, overwrite.
  - `OverwriteIfDifferentSize`: skip when the sizes are equal, else overwrite.
  - `Resume`: when the target is smaller than the source and the backend can resume in that direction
    (`caps().resume_download` / `resume_upload`), continue from the target size (uploads ask
    `upload_resume_offset`, so S3 can answer with its multipart state); otherwise overwrite. If the target was
    not a prefix of the source, verification fails and the retry starts from 0.
  - `Rename`: `rename_to` is a new name in the same directory (or a full path if it starts with `/`, or is an
    absolute local path for downloads); without it the first free `name (1).ext`, `name (2).ext`, ... is used
    (the extension is what follows the last dot; `.hidden` becomes `.hidden (1)`, `a.tar.gz` becomes
    `a.tar (1).gz`). The job's `local` or `remote` changes accordingly, and the new name is checked for a conflict
    again.
  - `Skip`: the job ends `Skipped`.
- `resume_possible` in the prompt is true when the target is smaller and the backend can resume that way.

## 6. Resume, retries, failure

- When a transfer starts, the job records that the target now holds its own partial data. Any later attempt of
  the same job (automatic retry, or `retry(id)` after Failed or Cancelled) skips the conflict check and resumes
  without asking: downloads from the local file length, uploads from `upload_resume_offset(remote, total)`, when
  the caps allow; otherwise from 0. `resumed_from` is the offset of the latest attempt.
- On a download error, the bytes received so far are flushed to the file before the error is handled, so the
  resume point is exact. A cancelled download can lose up to the 256 KiB write buffer; the resume then starts a
  little earlier.
- Retries: errors with `is_retryable()` are retried up to `config.retries` times with a delay of
  `retry_delay * 2^n` (n = 0, 1, ...), capped at 30 s; `attempts` counts them and `error` shows the last error
  while waiting. Connection errors are retried too (`connect` failures count as attempts). A fresh connection is
  used after errors with `needs_new_connection()`; other errors keep the connection. Non-retryable errors fail at
  once. A retry after a checksum or size mismatch starts from byte 0, not from the partial data.
- One free retry: when a connection taken from the pool fails before the attempt moved any data, the job logs "Idle
  connection was closed ... reconnecting" and tries again on a new connection without counting an attempt, since
  servers close idle connections all the time. Once data has moved (the progress counter passed the attempt's start
  offset), a failure is a real interruption and counts as a retry, with its "Retrying" line. Before that rule a
  connection killed in the middle of a transfer also went through the free path, so it was neither counted nor
  shown (`failure_after_data_on_a_pooled_connection_counts_as_a_retry`).
- `retry(id)` resets `attempts` and the error and re-queues the job at its old position.

## 7. Verification and modification time

- After each file: the size check compares the local file length with the remote `stat` size (uploads) or with the
  source size (downloads: the size from the listing or request on the first attempt, a fresh remote `stat` on
  every retry and whenever the request had no size or time). A mismatch is `Error::ChecksumMismatch("size of ...
  is X bytes, expected Y")`, which is retried from 0. The result is at least `Verification::SizeOnly`.
- When `config.verify_checksums` and `caps().checksum` is `Some`, `backend.checksum(remote)` is called; on
  `Some(c)` the local file is hashed with `hash::hash_file(&local, c.kind)`. Match gives
  `Verification::Checksum(kind)`; mismatch is `Error::ChecksumMismatch` (retried from 0, then Failed).
  `Ok(None)` or `Unsupported` leave `SizeOnly`.
- `config.preserve_mtime`: downloads set the local file's mtime from the remote entry; uploads call `set_mtime`
  when `caps().set_mtime` (an `Unsupported` answer is ignored, other errors are logged and do not fail the file).

## 8. Speed, ETA, notifications, snapshots

- Progress is counted with atomics: each running job has an `AtomicU64` with its absolute byte position and the
  engine has a global byte counter. Uploads count in the backend's progress callback (bytes the server took);
  downloads count in the engine's writer around the local file (bytes written), and the backend's callback is a
  no-op for them. Both only do relaxed `fetch_add`s. Downloads count at the file because every backend writes
  before it reports, and the writer sees each throttled piece: an SFTP reply or an FTP read is up to 256 KiB,
  which at a low limit would move the progress in jumps of several seconds.
- A ticker task wakes every 100 ms while anything is active (it sleeps on a `Notify` otherwise and exits when
  the engine is dropped). It samples every running job and the global counter into deques and computes speed
  over the last ~2 s (from the newest sample that is at least 2 s old). If any byte count or speed changed, it
  bumps `version` and calls the notify callback once: progress-only notifications are therefore at most about
  10 per second. Structural changes (enqueue, state changes, prompts, removals) bump `version` and notify at once.
  The ticker also closes idle connections after the idle timeout.
- A sample queue restarts when its newest sample is 2 s old or more, or when the count went backwards (a retry from
  byte 0). Without that, the first speed after an idle gap was averaged over the gap and showed kilobytes per second
  for a transfer running at 500 MB/s.
- A directory job has its own counter (`DirAgg::moved`) that every child's progress callback also adds to, and its
  own sample queue. It is seeded when the first child starts and sampled while the directory is not finished. The
  directory's speed used to be the sum of its running children's speeds, but a child's speed is 0 until the ticker
  has seen it once. Files that finish within one 100 ms tick therefore never counted, and a tree of small files
  showed no speed and no ETA (`directory_speed_stays_up_with_small_files`: 17 of 19 snapshots blank before, 0 after).
  Skipped files add nothing to `moved`, so skipping existing files does not show as a burst of speed.
- `eta_secs = ceil((size - transferred) / speed)` when the size is known and the speed is above 0.
- `snapshot()` caches the last built snapshot by `version`; when nothing changed it only clones the cache.
  `snapshot_shared()` returns the cached `Arc<QueueSnapshot>` without cloning (new method).
- Lists are bounded: by default `queued` holds the first 1000 unfinished jobs in queue order, `failed` the first
  1000 failed or cancelled jobs, `successful` the 1000 most recent successful ones. The new fields
  `queued_count`, `failed_count`, `successful_count` and `running_count` always give the full counts, and
  `total_bytes` / `done_bytes` always cover every unfinished file job. `set_snapshot_limit(n)` changes the
  bound; `set_snapshot_limit(usize::MAX)` gives the full lists. The GUI should show the counts in the tab titles.

## 9. Logging

- `ctx.log` (source = the worker's connection, `transfer N`): scan start and end, every file start
  ("Starting upload of ... to ... (size)"), resume ("Resuming ... at byte X of Y"), retry ("Retrying ... in 0.5 s
  (attempt 1 of 3): error"), verification failures, skips with their reason, failures (`Error` level), completion
  with bytes, time, average speed and the verification result ("File transfer successful: ..., 1.2 MiB in 0.31 s
  (3.9 MiB/s), SHA-256 verified"), cancellations, renames, idle reconnects, conflict prompts.
- `config.transfer_log`: one line per finished file job (done, skipped, failed after the last retry, cancelled),
  tab-separated: ISO time in UTC with milliseconds (`2026-12-22T10:04:05.123Z`), `upload`/`download`, site
  display name, remote path, local path, bytes moved in the last run (without the resumed part), seconds,
  average bytes per second, result (`done`, `skipped`, `cancelled`, `failed: <error>`), verification (`none`,
  `size`, or the hash label such as `SHA-256`). Tabs and newlines inside fields are replaced by spaces. Directory
  jobs are not written. The file is opened in append mode and its parent directories are created.

## 10. Speed limits

- `EngineConfig::download_limit` and `upload_limit` are bytes per second, 0 = no limit. Each direction has one
  `Limiter` owned by the engine and shared by every worker and every connection, so the limit is for the whole
  engine, as in FileZilla, not per transfer. `set_config` changes them at once; running jobs are not touched.
- Where: the worker wraps the local file in `Throttled`, the writer of a download and the reader of an upload. The
  backend reads from or writes into that wrapper, so all protocols are limited in one place and the network follows
  through flow control: SFTP issues its next read requests only after a reply was written, FTP and HTTP stop reading
  their sockets. The browse connection (listings) is not limited.
- The limiter is a virtual clock (GCRA): every grant of n bytes moves the clock by n / rate; a grant may be used once
  the clock is at most 100 ms ahead of now. So the rate holds over any interval, the largest burst is 100 ms worth
  of bytes (after an idle pause), and idle time does not pile up credit. Grants are 1/20 s of bytes (1 KiB to
  256 KiB), taken in the order they were asked for, so parallel jobs with the same buffer sizes share the limit
  evenly and progress moves about 20 times per second even at a few KiB/s. A grant that waits sleeps on a tokio
  timer until its time; there is no polling loop.
- A new limit resets the clock and bumps a generation number. A waiting grant wakes at least every 250 ms, sees
  the new generation, drops its old reservation and asks again under the new limit, so raising a limit from
  1 KiB/s or turning it off takes effect within a quarter of a second, and lowering it takes effect on the next
  grant.
- With no limit the wrapper costs one relaxed atomic load per read or write and passes buffers whole.
- Known effects: SFTP keeps up to 8 MiB of read requests in flight, so at the start of a limited download, and
  when a limit is lowered, the network briefly runs ahead of the file by up to that much; the file and the queue
  follow the limit. S3 signs each request body, so it reads a whole part (8 MiB, or the whole file below 16 MiB)
  before sending it: under an upload limit the part is read at the limit and then sent at full speed, and the
  queue moves part by part.

Tests: `limit.rs` unit tests run on tokio's paused clock, so the timing checks are exact (a 5 MiB write at
1 MiB/s takes 4.9 s, two streams finish within 0.2 s of each other, a 256 KiB write at 64 KiB/s reports progress
at least every 50 ms, unlimited writes go through in one piece, raising and lowering mid-stream).
`tests/limits.rs` runs the engine in real time with the fault backend: two parallel downloads and two parallel
uploads of 1.25 MiB under 1 MiB/s must take between 2.35 s and 2.9 s + 0.3 s with both jobs finishing in the
last 15 % and the queue speed within 12 % of 1 MiB/s; raising the limit mid-download; lowering an upload to
256 KiB/s (measured rate within 20 %) and lifting it; an upload limit does not slow a download; progress at
8 KiB/s still moves every half second.

## 11. API additions (all additive)

- `QueueSnapshot`: `queued_count`, `failed_count`, `successful_count`, `running_count`.
- `Engine`: `snapshot_shared() -> Arc<QueueSnapshot>`, `set_snapshot_limit(usize)`, `config() -> EngineConfig`,
  `set_config(EngineConfig)` (for the settings dialog: parallel, checksums, default action, timestamps, log,
  speed limits),
  `set_idle_timeout(Duration)`, `open_connections() -> usize`.
- Behaviour change visible to the GUI: the three lists are bounded to 1000 entries by default (section 8).

## 12. Tests and measurements

Tests are in `tests/engine.rs` with helpers in `tests/common/mod.rs`: a `TestConnector` returns a `FaultBackend`
that wraps `wherry_core::local::LocalBackend` rooted in a temp dir. The wrapper can fail the next transfer after
N bytes (writing exactly N bytes first), fail the next K transfers before any byte, fail the first K connects,
return a wrong checksum, add latency to every operation and a delay per 64 KiB chunk, switch resume off, and
counts connects, open connections (max), closes, drops, concurrent operations (max), concurrent transfers (max),
stats, mkdirs, lists and `set_mtime` calls.

Measured on a shared AMD EPYC 7B13 Linux machine (32-CPU quota, other builds running at the same time):

- Directory trees of 2,100 files in 152 nested directories with 200 µs latency per operation and `parallel = 4`:
  maximum open connections 4, maximum concurrent operations 4, maximum concurrent transfers 4, 4 connects, 152
  `mkdir` calls for 152 directories (upload) and 152 `list` calls (download); every file byte-identical.
- Snapshot with 20,000 queued jobs (paused engine), timed with `Instant` in `snapshot_with_20000_queued_jobs`:
  debug build: `enqueue_many` 88 ms, first full snapshot 21 ms, `snapshot_shared` from cache 0.2 µs, `version()`
  50 ns, clone of the cached full snapshot 12 ms, with the default 1000-entry bound the rebuild is 6 ms (mostly
  iterating 20,000 jobs for the byte totals) and a cached clone 0.24 ms. Release build: `enqueue_many` 39 ms,
  first full snapshot 17 ms, full clone 10 ms, bounded clone 0.12 ms.
- Notifications during a 1.3 s single-file transfer: 17 calls (structural plus at most one per 100 ms tick).
- Engine overhead, `bench_10000_small_files` (ignored by default; run with
  `cargo test --release -p wherry-xfer --test engine -- --ignored --nocapture bench`), 10,000 files of 512 bytes
  uploaded to `LocalBackend` with checksums and mtime on: 2,466 files/s with `parallel = 1`, 6,844 with 4,
  13,029 with 8. A directory upload of 10,000 files (scan included, checksums and mtime off): 4,532, 13,626 and
  23,148 files/s.
