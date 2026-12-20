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

## 4. Tests

`cargo test --workspace`: 105 passed, 0 failed (1 pre-existing ignored).
New: `human_bytes` formatting, `available_at` on a real directory, and
`available_at` walking up to an existing ancestor for a folder that does not
exist yet.

## Caveats, stated plainly

- The pre-flight check is per task. Four tasks that each fit alone can still
  exceed the volume together; that case lands on the mid-flight stop, not on a
  queue-wide budget. A shared reservation is not implemented.
- `ENOSPC` error classification checks `errno` 28 (POSIX) and 112 (Windows)
  directly rather than `io::ErrorKind::StorageFull`, which is newer than the
  minimum Rust this project builds with.
- Unknown-length transfers (chunked, some stream formats) cannot be pre-checked;
  they rely on the write-error path.
- Filling a plain HFS image to 100% wedges macOS I/O on that volume (observed
  during testing, needed a force detach). That is an artifact of the test rig,
  not of the engine; keep test fills under ~90%.
