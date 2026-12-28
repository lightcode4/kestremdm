use sha2::{Digest, Sha256};
use std::path::Path;

/// Big enough that a fast disk streams instead of answering one small read at a time.
const READ_BLOCK: usize = 4 * 1024 * 1024;

pub async fn compute_sha256(path: &Path) -> std::io::Result<String> {
    let hasher = read_and_hash(path, 0, None).await?;
    Ok(hex::encode(hasher.finalize()))
}

/// SHA-256 of `len` bytes starting at `start`.
///
/// Reading the range back off disk rather than hashing the bytes in flight is
/// deliberate: it verifies what was actually written, which is the thing a later
/// resume depends on. A chunk that was accepted from the socket but torn on the
/// way to the file would otherwise hash correctly and be trusted on the next run.
pub async fn sha256_range(path: &Path, start: u64, len: u64) -> std::io::Result<String> {
    let hasher = hash_prefix(path, start, len).await?;
    Ok(hex::encode(hasher.finalize()))
}

/// The running digest after `len` bytes from `start`, for a segment that continues.
pub(crate) async fn hash_prefix(path: &Path, start: u64, len: u64) -> std::io::Result<Sha256> {
    read_and_hash(path, start, Some(len)).await
}

/// One thread for the whole job. Through tokio's file every 256 KiB was a round
/// trip to another thread, and the hashing ran on the threads that serve sockets.
async fn read_and_hash(path: &Path, start: u64, len: Option<u64>) -> std::io::Result<Sha256> {
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || {
        use std::io::{Read, Seek, SeekFrom};

        let mut file = std::fs::File::open(path)?;
        file.seek(SeekFrom::Start(start))?;
        let mut hasher = Sha256::new();
        let mut remaining = len.unwrap_or(u64::MAX);
        let mut buf = vec![0u8; remaining.min(READ_BLOCK as u64) as usize];
        while remaining > 0 {
            let want = remaining.min(buf.len() as u64) as usize;
            let n = match file.read(&mut buf[..want]) {
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            if n == 0 {
                if len.is_none() {
                    break;
                }
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "file ended inside the segment",
                ));
            }
            hasher.update(&buf[..n]);
            remaining -= n as u64;
        }
        Ok(hasher)
    })
    .await
    .map_err(std::io::Error::other)?
}
