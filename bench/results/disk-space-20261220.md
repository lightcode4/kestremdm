# Disk-space guard — measured 2026-12-20

What is claimed: KestremDM refuses a download it cannot fit, and stops one whose
volume fills underneath it, instead of dying on `ENOSPC` late in the transfer.

Measured on macOS 26 (Apple Silicon), `kestrem-cli` release build, local HTTP
server, macOS HFS disk images used as fixed-size volumes so the numbers are
reproducible and the host disk is never involved.

## 1. Pre-flight refusal

| Item | Value |
|---|---|
| Volume | 64 MB image, 65.5 MB free |
| File | 200 MB (`Content-Length` known) |
| Command | `kestrem http://127.0.0.1:8911/big.bin 8 /Volumes/ktestram` |
| Result | `Failed: Not enough disk space: 209.7 MB still to download, 65.5 MB free where this file goes` |
| Wall clock to failure | **1.1 s** |
| Bytes written | **0** |

The file is never opened: the check runs before preallocation, so a doomed
transfer costs one `fstatfs`, not 65 MB of writes and a delete.

## 2. Mid-flight stop (volume filled from outside)

| Item | Value |
|---|---|
| Volume | 256 MB image, 250 MB free at start |
| File | 200 MB from a throttled origin (2.5 MB/s observed) |
| Interference | 150 MB written by another process 3 s into the transfer |
| Result | `Failed: Disk filled while downloading: 204.5 MB still to fetch, 52.4 MB free` |
| Bytes before stop | 5.0 MB of 200 MB |
| Detection latency | ≤ 2 s (watcher interval) |

Note: the engine preallocates with `set_len(total)`, and on HFS that reserves the
range — so the volume showed 206 MB used right after the transfer started. That
is why the guard tripped early and why the reported "still to fetch" is the full
remaining size rather than a 97%-complete tail. On APFS the same call is sparse
and the guard would trip later; both are correct, the difference is when the
volume reports the space as gone.

## 3. Regression — roomy volume

`kestrem http://127.0.0.1:8911/big.bin 8 /tmp/dlout` → `Completed`, 200 MB,
SHA-256 `72abf2ca…32889da`. Guard is silent when there is room.

## 4. Queue-wide reservation

Per-task pre-flight never saw the real failure: four tasks that each fit alone
start together, all four pass their own check, and the volume runs out under all
of them at once.

`dispatch_queued` now keeps a reservation **per volume** — the owed bytes of
every running task are subtracted from that volume's free space before a queued
task is allowed to start. Volume identity is the filesystem device (`st_dev` on
Unix, drive prefix on Windows), not the folder: `~/Downloads` and
`/Volumes/USB/Downloads` are one pool each, `~/Downloads` and `~/Downloads/Videos`
are the same pool. A task that does not fit stays **Queued** with
`Waiting for space: 2.9 GB needed, 1.1 GB free after what is already running`,
visible in the row as a red "Waiting for space" status. Because the scheduler
re-plans every 500 ms, it starts by itself the moment space appears.

Test: `queue_reserves_space_across_tasks` — 100 MB free, two 60 MB tasks. The
first starts, the second is held with the message, and when free space rises to
200 MB the second starts and the note clears. `partial` and unknown-length tasks
still go ahead, since nothing can be promised about them.

## 5. Tests

`cargo test --release -p kestrem-engine --lib`: 110 passed, 0 failed (1
pre-existing ignored). New: `human_bytes` formatting, `available_at` on a real
directory, `available_at` walking up to an existing ancestor for a folder that
does not exist yet, `queue_reserves_space_across_tasks` for the reservation, and
`queue_reserves_space_across_folders_on_one_volume` for the volume key.

## Caveats, stated plainly

- Folder-level thinking was the earlier version's bug: two rules pointing at
  different folders on one disk bought the same free space twice.
- The reservation covers queued tasks the scheduler starts. A task started by
  hand (resume, or a one-shot CLI download) bypasses the reservation and is
  covered only by its own pre-flight and the mid-flight stop.
- `ENOSPC` error classification checks `errno` 28 (POSIX) and 112 (Windows)
  directly rather than `io::ErrorKind::StorageFull`, which is newer than the
  minimum Rust this project builds with.
- Unknown-length transfers (chunked, some stream formats) cannot be pre-checked;
  they rely on the write-error path.
- Filling a plain HFS image to 100% wedges macOS I/O on that volume (observed
  during testing, needed a force detach). That is an artifact of the test rig,
  not of the engine; keep test fills under ~90%.
