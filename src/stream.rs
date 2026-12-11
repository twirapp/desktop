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

use anyhow::{Context as _, Result, bail};
use bytes::Bytes;
use symphonia::core::io::MediaSource;

use crate::innertube::append_range_param;

const FIRST_BLOCK_SIZE: u64 = 128 * 1024;
const BLOCK_SIZE: u64 = 512 * 1024;
const MAX_CACHED_BLOCKS: usize = 32; // ~16 MiB ceiling

/// Synchronous `Read + Seek + MediaSource` backed by async `reqwest` range requests.
pub struct HttpRangeReader {
    rt: tokio::runtime::Handle,
    http: reqwest::Client,
    url: String,
    user_agent: String,
    cookie_header: Option<String>,
    total_len: u64,
    pos: u64,
    blocks: HashMap<usize, Bytes>,
    lru: VecDeque<usize>,
    cancelled: Arc<AtomicBool>,
}

impl HttpRangeReader {
    /// Opens a seekable range reader. If `known_len` is `None`, probes total length via a small
    /// range request first.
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
            total_len: known_len.unwrap_or(0),
            pos: 0,
            blocks: HashMap::new(),
            lru: VecDeque::new(),
            cancelled,
        };

        // Pre-fetch block 0 immediately so container headers are ready and total length is known.
        let first_end = if reader.total_len > 0 {
            reader.total_len.min(FIRST_BLOCK_SIZE).saturating_sub(1)
        } else {
            FIRST_BLOCK_SIZE.saturating_sub(1)
        };
        let (bytes, probed_total) = reader.fetch_range(0, first_end)?;
        if reader.total_len == 0 {
            reader.total_len = probed_total.unwrap_or(bytes.len() as u64);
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
        let end = (start + size)
            .min(self.total_len)
            .saturating_sub(1)
            .max(start);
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
            if start >= self.total_len {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "range past end of stream",
                ));
            }
            let (data, _) = self
                .fetch_range(start, end)
                .map_err(|err| io::Error::other(err.to_string()))?;
            self.insert_block(idx, data);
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
            for attempt in 0..2 {
                if cancelled.load(Ordering::Relaxed) {
                    bail!("playback cancelled");
                }
                let mut req = http
                    .get(&req_url)
                    .header("User-Agent", &ua)
                    .timeout(Duration::from_secs(15));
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
                            last_err = Some(anyhow::anyhow!(
                                "HTTP {status} fetching range {start}-{end}"
                            ));
                            if status.as_u16() == 403 || status.as_u16() == 404 {
                                break;
                            }
                            if attempt == 0 {
                                tokio::time::sleep(Duration::from_millis(200)).await;
                                continue;
                            }
                            break;
                        }
                        let total = parse_content_range_total(resp.headers());
                        let bytes = resp.bytes().await.context("read stream range bytes")?;
                        if bytes.is_empty() {
                            bail!("empty response for range {start}-{end}");
                        }
                        return Ok((bytes, total));
                    }
                    Err(err) => {
                        last_err = Some(err.into());
                        if attempt == 0 {
                            tokio::time::sleep(Duration::from_millis(200)).await;
                        }
                    }
                }
            }
            Err(last_err.unwrap_or_else(|| anyhow::anyhow!("range fetch failed")))
        })
    }
}

fn parse_content_range_total(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    if let Some(cr) = headers
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        && let Some((_, total)) = cr.rsplit_once('/')
        && let Ok(n) = total.trim().parse::<u64>()
    {
        return Some(n);
    }
    headers
        .get(reqwest::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
}

impl Read for HttpRangeReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.cancelled.load(Ordering::Relaxed) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "playback cancelled",
            ));
        }
        if buf.is_empty() || self.pos >= self.total_len {
            return Ok(0);
        }
        let idx = Self::block_index(self.pos);
        let (block_start, _) = self.block_bounds(idx);
        let offset_in_block = (self.pos - block_start) as usize;
        let block = self.ensure_block(idx)?;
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
            SeekFrom::End(delta) => (self.total_len as i64).saturating_add(delta),
        };
        if next < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek before start of stream",
            ));
        }
        self.pos = (next as u64).min(self.total_len);
        Ok(self.pos)
    }
}

impl MediaSource for HttpRangeReader {
    fn is_seekable(&self) -> bool {
        self.total_len > 0
    }

    fn byte_len(&self) -> Option<u64> {
        (self.total_len > 0).then_some(self.total_len)
    }
}

/// Fetches a single byte range asynchronously (used by the fragmented-MP4 video pipeline).
pub async fn fetch_exact_range(
    http: &reqwest::Client,
    url: &str,
    start: u64,
    end: u64,
    user_agent: &str,
    cookie_header: Option<&str>,
) -> Result<Bytes> {
    let is_googlevideo = url.contains("googlevideo.com");
    let req_url = if is_googlevideo {
        append_range_param(url, start, end)
    } else {
        url.to_owned()
    };
    let mut req = http
        .get(&req_url)
        .header("User-Agent", user_agent)
        .timeout(Duration::from_secs(15));
    if !is_googlevideo {
        req = req.header("Range", format!("bytes={start}-{end}"));
    }
    if let Some(c) = cookie_header {
        req = req.header("Cookie", c);
    }
    let resp = req
        .send()
        .await
        .with_context(|| format!("fetch range {start}-{end}"))?
        .error_for_status()
        .with_context(|| format!("HTTP error fetching range {start}-{end}"))?;
    resp.bytes().await.context("read range bytes")
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
