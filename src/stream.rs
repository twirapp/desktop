//! Seekable, bounded-memory HTTP range media stream for Symphonia and fragmented-MP4 video.
//!
//! Fetches fixed-size blocks using YouTube's `&range=start-end` query parameter (or standard HTTP
//! `Range` headers), keeps at most ~16 MiB in an LRU block cache so long streams stay light in
//! RAM, and respects atomic cancellation immediately on skip/stop.

use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Result, bail};
use bytes::Bytes;
use symphonia::core::io::MediaSource;

use crate::innertube::append_range_param;

const FIRST_BLOCK_SIZE: u64 = 128 * 1024;
const BLOCK_SIZE: u64 = 512 * 1024;
const MAX_CACHED_BLOCKS: usize = 32; // ~16 MiB ceiling
const RANGE_RETRY_ATTEMPTS: usize = 4;
const RANGE_RETRY_BACKOFF_MS: [u64; 3] = [200, 500, 1_200];

/// Synchronous `Read + Seek + MediaSource` backed by async `reqwest` range requests.
pub struct HttpRangeReader {
    rt: tokio::runtime::Handle,
    http: reqwest::Client,
    url: String,
    user_agent: String,
    cookie_header: Option<String>,
    total_len: Option<u64>,
    pos: u64,
    blocks: HashMap<usize, Bytes>,
    lru: VecDeque<usize>,
    cancelled: Arc<AtomicBool>,
}

impl HttpRangeReader {
    /// Opens a seekable range reader. If `known_len` is `None`, probes total length via
    /// `Content-Range` on the first block or discovers EOF dynamically when a short block arrives.
    pub fn open(
        rt: tokio::runtime::Handle,
        http: reqwest::Client,
        url: String,
        known_len: Option<u64>,
        user_agent: String,
        cookie_header: Option<String>,
        cancelled: Arc<AtomicBool>,
    ) -> Result<Self> {
        let mut reader = Self {
            rt,
            http,
            url,
            user_agent,
            cookie_header,
            total_len: known_len.filter(|&len| len > 0),
            pos: 0,
            blocks: HashMap::new(),
            lru: VecDeque::new(),
            cancelled,
        };

        // Pre-fetch block 0 immediately so container headers are ready and total length is known
        // when the server sends a `Content-Range` header.
        let first_end = match reader.total_len {
            Some(total) => total.min(FIRST_BLOCK_SIZE).saturating_sub(1),
            None => FIRST_BLOCK_SIZE.saturating_sub(1),
        };
        let expected_len = first_end + 1;
        let (bytes, probed_total) = reader.fetch_range(0, first_end)?;
        if reader.total_len.is_none() {
            if let Some(total) = probed_total {
                reader.total_len = Some(total);
            } else if (bytes.len() as u64) < expected_len {
                // Server returned fewer bytes than requested from offset 0 -> full stream fit in block 0.
                reader.total_len = Some(bytes.len() as u64);
            }
        }
        reader.insert_block(0, bytes);
        Ok(reader)
    }

    fn block_index(offset: u64) -> usize {
        if offset < FIRST_BLOCK_SIZE {
            0
        } else {
            1 + ((offset - FIRST_BLOCK_SIZE) / BLOCK_SIZE) as usize
        }
    }

    fn block_bounds(&self, idx: usize) -> (u64, u64) {
        let start = if idx == 0 {
            0
        } else {
            FIRST_BLOCK_SIZE + (idx as u64 - 1) * BLOCK_SIZE
        };
        let size = if idx == 0 {
            FIRST_BLOCK_SIZE
        } else {
            BLOCK_SIZE
        };
        let end = match self.total_len {
            Some(total) => (start + size).min(total).saturating_sub(1).max(start),
            None => (start + size).saturating_sub(1).max(start),
        };
        (start, end)
    }

    fn insert_block(&mut self, idx: usize, data: Bytes) {
        if self.blocks.contains_key(&idx) {
            return;
        }
        while self.lru.len() >= MAX_CACHED_BLOCKS {
            if let Some(evict) = self.lru.pop_front() {
                self.blocks.remove(&evict);
            }
        }
        self.blocks.insert(idx, data);
        self.lru.push_back(idx);
    }

    fn ensure_block(&mut self, idx: usize) -> io::Result<&Bytes> {
        if !self.blocks.contains_key(&idx) {
            if self.cancelled.load(Ordering::Relaxed) {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "playback cancelled",
                ));
            }
            let (start, end) = self.block_bounds(idx);
            if let Some(total) = self.total_len
                && start >= total
            {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "range past end of stream",
                ));
            }
            let expected_len = (end - start) + 1;
            match self.fetch_range(start, end) {
                Ok((data, probed_total)) => {
                    if self.total_len.is_none() {
                        if let Some(total) = probed_total {
                            self.total_len = Some(total);
                        } else if (data.len() as u64) < expected_len {
                            self.total_len = Some(start + data.len() as u64);
                        }
                    }
                    self.insert_block(idx, data);
                }
                Err(err) if self.total_len.is_none() && is_eof_range_error(&err) => {
                    self.total_len = Some(start);
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "reached end of unbounded stream",
                    ));
                }
                Err(err) => {
                    return Err(io::Error::other(err.to_string()));
                }
            }
        }
        self.blocks
            .get(&idx)
            .ok_or_else(|| io::Error::other("missing cached stream block"))
    }

    fn fetch_range(&self, start: u64, end: u64) -> Result<(Bytes, Option<u64>)> {
        let is_googlevideo = self.url.contains("googlevideo.com");
        let req_url = if is_googlevideo {
            append_range_param(&self.url, start, end)
        } else {
            self.url.clone()
        };
        let http = self.http.clone();
        let ua = self.user_agent.clone();
        let cookie = self.cookie_header.clone();
        let cancelled = Arc::clone(&self.cancelled);

        self.rt.block_on(async move {
            let mut last_err = None;
            for attempt in 0..RANGE_RETRY_ATTEMPTS {
                if cancelled.load(Ordering::Relaxed) {
                    bail!("playback cancelled");
                }
                let mut req = http
                    .get(&req_url)
                    .header("User-Agent", &ua)
                    .timeout(Duration::from_secs(20));
                if !is_googlevideo {
                    req = req.header("Range", format!("bytes={start}-{end}"));
                }
                if let Some(c) = &cookie {
                    req = req.header("Cookie", c);
                }
                match req.send().await {
                    Ok(resp) => {
                        let status = resp.status();
                        if !status.is_success() {
                            let code = status.as_u16();
                            last_err = Some(anyhow::anyhow!(
                                "HTTP {status} fetching range {start}-{end}"
                            ));
                            if code == 403 && start == 0 && is_googlevideo && attempt < 2 {
                                sleep_unless_cancelled(&cancelled, 1_500).await;
                                continue;
                            }
                            if matches!(code, 403 | 404 | 410 | 416) {
                                break;
                            }
                            if let Some(delay) = RANGE_RETRY_BACKOFF_MS.get(attempt) {
                                sleep_unless_cancelled(&cancelled, *delay).await;
                                continue;
                            }
                            break;
                        }
                        let total = parse_content_range_total(resp.headers());
                        match resp.bytes().await {
                            Ok(bytes) if !bytes.is_empty() => return Ok((bytes, total)),
                            Ok(_) => {
                                last_err =
                                    Some(anyhow::anyhow!("empty response for range {start}-{end}"));
                                // An empty 200 on an unbounded stream indicates EOF; retry once on
                                // known-length streams in case of a truncated CDN response.
                                if attempt >= 1 {
                                    break;
                                }
                                sleep_unless_cancelled(&cancelled, RANGE_RETRY_BACKOFF_MS[0]).await;
                            }
                            Err(err) => {
                                last_err = Some(
                                    anyhow::Error::from(err)
                                        .context(format!("read stream range {start}-{end} bytes")),
                                );
                                if let Some(delay) = RANGE_RETRY_BACKOFF_MS.get(attempt) {
                                    sleep_unless_cancelled(&cancelled, *delay).await;
                                    continue;
                                }
                                break;
                            }
                        }
                    }
                    Err(err) => {
                        last_err = Some(err.into());
                        if let Some(delay) = RANGE_RETRY_BACKOFF_MS.get(attempt) {
                            sleep_unless_cancelled(&cancelled, *delay).await;
                        }
                    }
                }
            }
            Err(last_err.unwrap_or_else(|| anyhow::anyhow!("range fetch failed")))
        })
    }
}

async fn sleep_unless_cancelled(cancelled: &AtomicBool, total_ms: u64) {
    let mut remaining = total_ms;
    while remaining > 0 && !cancelled.load(Ordering::Relaxed) {
        let step = remaining.min(50);
        tokio::time::sleep(Duration::from_millis(step)).await;
        remaining = remaining.saturating_sub(step);
    }
}

fn is_eof_range_error(err: &anyhow::Error) -> bool {
    let msg = format!("{err:#}");
    msg.contains("HTTP 416") || msg.contains("empty response for range")
}

/// Parses the total byte length from a `Content-Range: bytes start-end/TOTAL` header.
///
/// Deliberately ignores plain `Content-Length`, because YouTube `&range=start-end` responses return
/// `HTTP 200 OK` with `Content-Length` equal to only the requested slice rather than the full file.
fn parse_content_range_total(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    let cr = headers
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())?;
    let (_, total) = cr.rsplit_once('/')?;
    total.trim().parse::<u64>().ok().filter(|&n| n > 0)
}

impl Read for HttpRangeReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.cancelled.load(Ordering::Relaxed) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "playback cancelled",
            ));
        }
        if buf.is_empty() {
            return Ok(0);
        }
        if let Some(total) = self.total_len
            && self.pos >= total
        {
            return Ok(0);
        }
        let idx = Self::block_index(self.pos);
        let (block_start, _) = self.block_bounds(idx);
        let offset_in_block = (self.pos - block_start) as usize;
        let block = match self.ensure_block(idx) {
            Ok(b) => b,
            Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => return Ok(0),
            Err(err) => return Err(err),
        };
        if offset_in_block >= block.len() {
            return Ok(0);
        }
        let avail = &block[offset_in_block..];
        let to_copy = buf.len().min(avail.len());
        buf[..to_copy].copy_from_slice(&avail[..to_copy]);
        self.pos += to_copy as u64;
        Ok(to_copy)
    }
}

impl Seek for HttpRangeReader {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let next: i64 = match pos {
            SeekFrom::Start(n) => n as i64,
            SeekFrom::Current(delta) => (self.pos as i64).saturating_add(delta),
            SeekFrom::End(delta) => {
                let Some(total) = self.total_len else {
                    return Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        "cannot seek from end when total stream length is unknown",
                    ));
                };
                (total as i64).saturating_add(delta)
            }
        };
        if next < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek before start of stream",
            ));
        }
        let clamped = match self.total_len {
            Some(total) => (next as u64).min(total),
            None => next as u64,
        };
        self.pos = clamped;
        Ok(self.pos)
    }
}

impl MediaSource for HttpRangeReader {
    fn is_seekable(&self) -> bool {
        self.total_len.is_some()
    }

    fn byte_len(&self) -> Option<u64> {
        self.total_len
    }
}

/// Fetches a single byte range asynchronously (used by the fragmented-MP4 video pipeline) with
/// transient retries and atomic cancellation support.
pub async fn fetch_exact_range(
    http: &reqwest::Client,
    url: &str,
    start: u64,
    end: u64,
    user_agent: &str,
    cookie_header: Option<&str>,
    cancelled: &AtomicBool,
) -> Result<Bytes> {
    let is_googlevideo = url.contains("googlevideo.com");
    let req_url = if is_googlevideo {
        append_range_param(url, start, end)
    } else {
        url.to_owned()
    };

    let mut last_err = None;
    for attempt in 0..RANGE_RETRY_ATTEMPTS {
        if cancelled.load(Ordering::Relaxed) {
            bail!("playback cancelled");
        }
        let mut req = http
            .get(&req_url)
            .header("User-Agent", user_agent)
            .timeout(Duration::from_secs(20));
        if !is_googlevideo {
            req = req.header("Range", format!("bytes={start}-{end}"));
        }
        if let Some(c) = cookie_header {
            req = req.header("Cookie", c);
        }
        match req.send().await {
            Ok(resp) => {
                let status = resp.status();
                if !status.is_success() {
                    let code = status.as_u16();
                    last_err = Some(anyhow::anyhow!(
                        "HTTP {status} fetching range {start}-{end}"
                    ));
                    if code == 403 && start == 0 && is_googlevideo && attempt < 2 {
                        sleep_unless_cancelled(cancelled, 1_500).await;
                        continue;
                    }
                    if matches!(code, 403 | 404 | 410 | 416) {
                        break;
                    }
                    if let Some(delay) = RANGE_RETRY_BACKOFF_MS.get(attempt) {
                        sleep_unless_cancelled(cancelled, *delay).await;
                        continue;
                    }
                    break;
                }
                match resp.bytes().await {
                    Ok(bytes) => return Ok(bytes),
                    Err(err) => {
                        last_err = Some(
                            anyhow::Error::from(err)
                                .context(format!("read range {start}-{end} bytes")),
                        );
                        if let Some(delay) = RANGE_RETRY_BACKOFF_MS.get(attempt) {
                            sleep_unless_cancelled(cancelled, *delay).await;
                            continue;
                        }
                        break;
                    }
                }
            }
            Err(err) => {
                last_err =
                    Some(anyhow::Error::from(err).context(format!("fetch range {start}-{end}")));
                if let Some(delay) = RANGE_RETRY_BACKOFF_MS.get(attempt) {
                    sleep_unless_cancelled(cancelled, *delay).await;
                }
            }
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("fetch range {start}-{end} failed")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{CONTENT_LENGTH, CONTENT_RANGE, HeaderMap, HeaderValue};

    #[test]
    fn block_indexing_covers_first_and_subsequent_blocks() {
        assert_eq!(HttpRangeReader::block_index(0), 0);
        assert_eq!(HttpRangeReader::block_index(FIRST_BLOCK_SIZE - 1), 0);
        assert_eq!(HttpRangeReader::block_index(FIRST_BLOCK_SIZE), 1);
        assert_eq!(
            HttpRangeReader::block_index(FIRST_BLOCK_SIZE + BLOCK_SIZE - 1),
            1
        );
        assert_eq!(
            HttpRangeReader::block_index(FIRST_BLOCK_SIZE + BLOCK_SIZE),
            2
        );
    }

    #[test]
    fn content_range_total_ignores_plain_content_length_from_youtube_range_slices() {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_LENGTH, HeaderValue::from_static("131072"));
        assert_eq!(parse_content_range_total(&headers), None);

        headers.insert(
            CONTENT_RANGE,
            HeaderValue::from_static("bytes 0-131071/4200000"),
        );
        assert_eq!(parse_content_range_total(&headers), Some(4_200_000));
    }

    #[test]
    fn range_reader_recovers_from_mid_stream_503_and_truncated_body_and_handles_unknown_length()
    -> Result<()> {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        use std::sync::atomic::AtomicUsize;

        let total_size = (FIRST_BLOCK_SIZE + BLOCK_SIZE + 64 * 1024) as usize;
        let payload: Arc<Vec<u8>> = Arc::new(
            (0..total_size)
                .map(|i| ((i * 31 + 17) % 251) as u8)
                .collect(),
        );
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let block1_attempts = Arc::new(AtomicUsize::new(0));
        let block2_attempts = Arc::new(AtomicUsize::new(0));
        let stop_server = Arc::new(AtomicBool::new(false));

        let payload_srv = Arc::clone(&payload);
        let b1 = Arc::clone(&block1_attempts);
        let b2 = Arc::clone(&block2_attempts);
        let stop_srv = Arc::clone(&stop_server);
        let server_thread = std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                if stop_srv.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(cloned) = stream.try_clone() else {
                    continue;
                };
                let mut reader = BufReader::new(cloned);
                let mut req_line = String::new();
                if reader.read_line(&mut req_line).is_err() {
                    continue;
                }
                let mut range_hdr = None;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some((k, v)) = line.split_once(':')
                        && k.eq_ignore_ascii_case("range")
                    {
                        range_hdr = Some(v.trim().to_owned());
                    }
                }
                let (start, end) = range_hdr
                    .as_deref()
                    .and_then(|v| v.strip_prefix("bytes="))
                    .and_then(|v| v.split_once('-'))
                    .map(|(a, b)| {
                        (
                            a.parse::<usize>().unwrap_or(0),
                            b.parse::<usize>().unwrap_or(payload_srv.len() - 1),
                        )
                    })
                    .unwrap_or((0, payload_srv.len() - 1));

                let mut out = stream;
                // Simulate a mid-stream HTTP 503 on first try of block 1 (~20-30s mark).
                if start == FIRST_BLOCK_SIZE as usize && b1.fetch_add(1, Ordering::Relaxed) == 0 {
                    let _ = out.write_all(
                        b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                    continue;
                }
                // Simulate a mid-body TCP drop on first try of block 2.
                if start == (FIRST_BLOCK_SIZE + BLOCK_SIZE) as usize
                    && b2.fetch_add(1, Ordering::Relaxed) == 0
                {
                    let _ = out.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 99999\r\nConnection: close\r\n\r\nabc",
                    );
                    continue;
                }

                if start >= payload_srv.len() {
                    let _ = out.write_all(
                        b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                    continue;
                }
                let clamped_end = end.min(payload_srv.len() - 1);
                let slice = &payload_srv[start..=clamped_end];
                // Intentionally return HTTP 200 with ONLY Content-Length (no Content-Range),
                // matching YouTube `&range=` responses when `contentLength` is omitted.
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    slice.len()
                );
                let _ = out.write_all(hdr.as_bytes());
                let _ = out.write_all(slice);
            }
        });

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;
        let http = reqwest::Client::new();
        let cancelled = Arc::new(AtomicBool::new(false));
        let url = format!("http://{addr}/audio.webm");

        let mut reader = HttpRangeReader::open(
            rt.handle().clone(),
            http,
            url,
            None, // unknown total length!
            "twir-test".to_owned(),
            None,
            cancelled,
        )?;

        let mut all = Vec::new();
        reader.read_to_end(&mut all)?;

        stop_server.store(true, Ordering::Relaxed);
        let _ = std::net::TcpStream::connect(addr);
        let _ = server_thread.join();

        assert_eq!(all.len(), payload.len());
        assert_eq!(all, *payload);
        assert!(block1_attempts.load(Ordering::Relaxed) >= 2);
        assert!(block2_attempts.load(Ordering::Relaxed) >= 2);
        Ok(())
    }
}
