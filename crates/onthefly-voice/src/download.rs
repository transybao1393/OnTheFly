//! Model downloads: streamed to a `.part` file, resumable, verified against a
//! pinned size and SHA-256, then renamed into place.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

use crate::VoiceError;

/// Minimum gap between progress callbacks (about ten per second).
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

pub(crate) fn part_path(dest: &Path) -> PathBuf {
    let mut name = dest.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    dest.with_file_name(name)
}

/// A client that lives only for one download, so no connection pool or
/// background task outlives it.
pub(crate) fn client() -> Result<reqwest::Client, VoiceError> {
    // reqwest is built without a bundled crypto provider. Install ring as the
    // process default; if the application already chose one, keep theirs.
    // rustls marks ring as deprecated because it lacks post-quantum key
    // exchange; it is used here because it builds without NASM or Go on
    // Windows, and every download is checked against a pinned SHA-256.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder()
        .user_agent("onthefly")
        .connect_timeout(Duration::from_secs(20))
        // Applies to each read, not to the whole transfer.
        .read_timeout(Duration::from_secs(45))
        .build()
        .map_err(|e| VoiceError::Download(e.to_string()))
}

/// Download `url` to `dest`.
///
/// * Bytes go straight to `<dest>.part`; `dest` only ever appears complete
///   and verified (atomic rename).
/// * A leftover `.part` from an interrupted run is resumed with a `Range`
///   request. That is safe because the finished file is hashed as a whole.
/// * `progress(received, total)` is called at most about ten times a second
///   and once at the end.
pub(crate) async fn download_file(
    client: &reqwest::Client,
    url: &str,
    dest: &Path,
    expected_size: u64,
    expected_sha256: &str,
    progress: impl Fn(u64, u64),
) -> Result<(), VoiceError> {
    let io = |e: std::io::Error| VoiceError::Io(e.to_string());
    if let Some(dir) = dest.parent() {
        tokio::fs::create_dir_all(dir).await.map_err(io)?;
    }
    let part = part_path(dest);

    let mut have = match tokio::fs::metadata(&part).await {
        Ok(m) if m.is_file() && m.len() <= expected_size => m.len(),
        Ok(_) => {
            // Larger than the real file (or not a file): cannot be a prefix.
            let _ = tokio::fs::remove_file(&part).await;
            0
        }
        Err(_) => 0,
    };

    if have < expected_size {
        let mut response = send(client, url, have).await?;
        if response.status() == reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
            let _ = tokio::fs::remove_file(&part).await;
            have = 0;
            response = send(client, url, 0).await?;
        }
        let status = response.status();
        let resumed = status == reqwest::StatusCode::PARTIAL_CONTENT && have > 0;
        if !status.is_success() {
            return Err(VoiceError::Download(format!("the server answered HTTP {}", status.as_u16())));
        }
        if !resumed {
            have = 0;
        }

        let mut file = tokio::fs::OpenOptions::new().create(true).write(true).append(resumed).truncate(!resumed).open(&part).await.map_err(io)?;
        let mut received = have;
        let mut last_report: Option<Instant> = None;
        loop {
            let chunk = match response.chunk().await {
                Ok(Some(chunk)) => chunk,
                Ok(None) => break,
                Err(e) => {
                    // Keep what arrived so the next attempt can resume.
                    let _ = file.flush().await;
                    return Err(VoiceError::Download(format!("connection lost after {received} of {expected_size} bytes: {e}")));
                }
            };
            received += chunk.len() as u64;
            if received > expected_size {
                drop(file);
                let _ = tokio::fs::remove_file(&part).await;
                return Err(VoiceError::Download("the server sent more data than the model is supposed to have".into()));
            }
            file.write_all(&chunk).await.map_err(io)?;
            if last_report.is_none_or(|t| t.elapsed() >= PROGRESS_INTERVAL) {
                last_report = Some(Instant::now());
                progress(received, expected_size);
            }
        }
        file.flush().await.map_err(io)?;
        file.sync_all().await.map_err(io)?;
        drop(file);
        if received < expected_size {
            return Err(VoiceError::Download(format!("the download stopped early at {received} of {expected_size} bytes; try again to resume")));
        }
    }

    let part_for_hash = part.clone();
    let actual = tokio::task::spawn_blocking(move || sha256_file(&part_for_hash)).await.map_err(|e| VoiceError::Io(e.to_string()))?.map_err(io)?;
    if !actual.eq_ignore_ascii_case(expected_sha256) {
        let _ = tokio::fs::remove_file(&part).await;
        return Err(VoiceError::ChecksumMismatch { expected: expected_sha256.to_string(), actual });
    }
    tokio::fs::rename(&part, dest).await.map_err(io)?;
    progress(expected_size, expected_size);
    Ok(())
}

async fn send(client: &reqwest::Client, url: &str, from: u64) -> Result<reqwest::Response, VoiceError> {
    let mut request = client.get(url);
    if from > 0 {
        request = request.header(reqwest::header::RANGE, format!("bytes={from}-"));
    }
    request.send().await.map_err(|e| VoiceError::Download(describe(&e)))
}

/// reqwest's Display stops at the outermost error; include the cause.
fn describe(e: &reqwest::Error) -> String {
    let mut text = e.to_string();
    let mut source = std::error::Error::source(e);
    while let Some(inner) = source {
        text.push_str(": ");
        text.push_str(&inner.to_string());
        source = inner.source();
    }
    text
}

/// Hash a file in 64 KiB steps, never holding more than that in memory.
pub(crate) fn sha256_file(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex(&hasher.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(DIGITS[(b >> 4) as usize] as char);
        out.push(DIGITS[(b & 15) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn payload(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 31 % 251) as u8).collect()
    }

    fn sha(bytes: &[u8]) -> String {
        hex(&Sha256::digest(bytes))
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Mode {
        /// Honours `Range`.
        Normal,
        /// Ignores `Range` and always sends everything with 200.
        NoRange,
        /// Announces the full length but closes after this many body bytes.
        CutAfter(usize),
        NotFound,
    }

    struct Server {
        url: String,
        /// The `Range` header of each request ("" when absent).
        ranges: Arc<Mutex<Vec<String>>>,
    }

    /// A tiny HTTP/1.1 file server on localhost.
    async fn serve(body: Vec<u8>, mode: Mode) -> Server {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/model.bin", listener.local_addr().unwrap());
        let ranges = Arc::new(Mutex::new(Vec::new()));
        let seen = ranges.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else { return };
                let body = body.clone();
                let seen = seen.clone();
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    let mut buf = [0u8; 1024];
                    while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                        match socket.read(&mut buf).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => request.extend_from_slice(&buf[..n]),
                        }
                    }
                    let request = String::from_utf8_lossy(&request).to_lowercase();
                    let range = request.lines().find_map(|l| l.strip_prefix("range: bytes=")).map(|r| r.trim().to_string());
                    seen.lock().unwrap().push(range.clone().unwrap_or_default());
                    let start = match (&range, mode) {
                        (Some(r), Mode::Normal | Mode::CutAfter(_)) => r.trim_end_matches('-').parse::<usize>().unwrap(),
                        _ => 0,
                    };
                    let head = if mode == Mode::NotFound {
                        "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_string()
                    } else if start > body.len() || (start == body.len() && start > 0) {
                        format!("HTTP/1.1 416 Range Not Satisfiable\r\ncontent-range: bytes */{}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n", body.len())
                    } else if start > 0 {
                        format!(
                            "HTTP/1.1 206 Partial Content\r\ncontent-range: bytes {start}-{}/{}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                            body.len() - 1,
                            body.len(),
                            body.len() - start
                        )
                    } else {
                        format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len())
                    };
                    let _ = socket.write_all(head.as_bytes()).await;
                    if mode != Mode::NotFound && start < body.len() {
                        let end = match mode {
                            Mode::CutAfter(n) => (start + n).min(body.len()),
                            _ => body.len(),
                        };
                        let _ = socket.write_all(&body[start..end]).await;
                    }
                    let _ = socket.shutdown().await;
                });
            }
        });
        Server { url, ranges }
    }

    fn test_client() -> reqwest::Client {
        client().unwrap()
    }

    #[tokio::test]
    async fn downloads_verifies_and_renames() {
        let body = payload(300_000);
        let server = serve(body.clone(), Mode::Normal).await;
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("nested").join("model.bin");
        let calls = Arc::new(AtomicUsize::new(0));
        let last = Arc::new(Mutex::new((0u64, 0u64)));
        let (c, l) = (calls.clone(), last.clone());
        download_file(&test_client(), &server.url, &dest, body.len() as u64, &sha(&body), move |got, total| {
            c.fetch_add(1, Ordering::SeqCst);
            let mut last = l.lock().unwrap();
            assert!(got >= last.0, "progress went backwards");
            *last = (got, total);
        })
        .await
        .unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), body);
        assert!(!part_path(&dest).exists());
        assert_eq!(*last.lock().unwrap(), (300_000, 300_000));
        // Local transfer takes well under a second: throttling must keep the
        // callback count far below one per chunk.
        let n = calls.load(Ordering::SeqCst);
        assert!((1..=12).contains(&n), "{n} progress calls");
    }

    #[tokio::test]
    async fn resumes_a_partial_file() {
        let body = payload(200_000);
        let server = serve(body.clone(), Mode::Normal).await;
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("model.bin");
        std::fs::write(part_path(&dest), &body[..120_000]).unwrap();
        let first = Arc::new(Mutex::new(None));
        let f = first.clone();
        download_file(&test_client(), &server.url, &dest, body.len() as u64, &sha(&body), move |got, _| {
            f.lock().unwrap().get_or_insert(got);
        })
        .await
        .unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), body);
        assert_eq!(*server.ranges.lock().unwrap(), vec!["120000-".to_string()]);
        assert!(first.lock().unwrap().unwrap() > 120_000, "progress should start from the resumed offset");
    }

    #[tokio::test]
    async fn restarts_when_the_server_ignores_range() {
        let body = payload(150_000);
        let server = serve(body.clone(), Mode::NoRange).await;
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("model.bin");
        // A stale prefix with the wrong content: must be discarded, not kept.
        std::fs::write(part_path(&dest), vec![7u8; 50_000]).unwrap();
        download_file(&test_client(), &server.url, &dest, body.len() as u64, &sha(&body), |_, _| {}).await.unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), body);
    }

    #[tokio::test]
    async fn interrupted_download_keeps_the_part_and_then_resumes() {
        let body = payload(180_000);
        let cut = serve(body.clone(), Mode::CutAfter(70_000)).await;
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("model.bin");
        let err = download_file(&test_client(), &cut.url, &dest, body.len() as u64, &sha(&body), |_, _| {}).await.unwrap_err();
        assert!(matches!(err, VoiceError::Download(_)), "{err:?}");
        assert!(!dest.exists(), "an incomplete file must never appear at the final path");
        let kept = std::fs::metadata(part_path(&dest)).unwrap().len();
        assert!(kept > 0 && kept <= 70_000, "kept {kept}");

        let good = serve(body.clone(), Mode::Normal).await;
        download_file(&test_client(), &good.url, &dest, body.len() as u64, &sha(&body), |_, _| {}).await.unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), body);
        assert_eq!(*good.ranges.lock().unwrap(), vec![format!("{kept}-")]);
    }

    #[tokio::test]
    async fn complete_part_is_verified_without_a_request() {
        let body = payload(50_000);
        let server = serve(body.clone(), Mode::Normal).await;
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("model.bin");
        std::fs::write(part_path(&dest), &body).unwrap();
        download_file(&test_client(), &server.url, &dest, body.len() as u64, &sha(&body), |_, _| {}).await.unwrap();
        assert!(dest.exists());
        assert!(server.ranges.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn wrong_hash_is_rejected_and_cleaned_up() {
        let body = payload(40_000);
        let server = serve(body.clone(), Mode::Normal).await;
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("model.bin");
        let err = download_file(&test_client(), &server.url, &dest, body.len() as u64, &"0".repeat(64), |_, _| {}).await.unwrap_err();
        assert!(matches!(err, VoiceError::ChecksumMismatch { .. }), "{err:?}");
        assert!(!dest.exists());
        assert!(!part_path(&dest).exists());
    }

    #[tokio::test]
    async fn oversized_and_missing_files_fail_cleanly() {
        let body = payload(40_000);
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("model.bin");

        let server = serve(body.clone(), Mode::Normal).await;
        let err = download_file(&test_client(), &server.url, &dest, 10_000, &sha(&body[..10_000]), |_, _| {}).await.unwrap_err();
        assert!(matches!(err, VoiceError::Download(_)), "{err:?}");
        assert!(!dest.exists() && !part_path(&dest).exists());

        let missing = serve(body.clone(), Mode::NotFound).await;
        let err = download_file(&test_client(), &missing.url, &dest, body.len() as u64, &sha(&body), |_, _| {}).await.unwrap_err();
        assert!(err.to_string().contains("404"), "{err}");
        assert!(!dest.exists());
    }

    #[test]
    fn hashes_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("abc");
        std::fs::write(&path, b"abc").unwrap();
        assert_eq!(sha256_file(&path).unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}
