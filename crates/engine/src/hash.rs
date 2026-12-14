use sha2::{Digest, Sha256};
use std::path::Path;
use tokio::fs::File;
use tokio::io::AsyncReadExt;

pub async fn compute_sha256(path: &Path) -> std::io::Result<String> {
    let mut file = File::open(path).await?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];

    loop {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }

    Ok(hex::encode(hasher.finalize()))
}

/// SHA-256 of `len` bytes starting at `start`.
///
/// Reading the range back off disk rather than hashing the bytes in flight is
/// deliberate: it verifies what was actually written, which is the thing a later
/// resume depends on. A chunk that was accepted from the socket but torn on the
/// way to the file would otherwise hash correctly and be trusted on the next run.
pub async fn sha256_range(path: &Path, start: u64, len: u64) -> std::io::Result<String> {
    use tokio::io::{AsyncSeekExt, SeekFrom};

    let mut file = File::open(path).await?;
    file.seek(SeekFrom::Start(start)).await?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut remaining = len;

    while remaining > 0 {
        let want = remaining.min(buf.len() as u64) as usize;
        let n = file.read(&mut buf[..want]).await?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "file ended inside the segment",
            ));
        }
        hasher.update(&buf[..n]);
        remaining -= n as u64;
    }

    Ok(hex::encode(hasher.finalize()))
}
