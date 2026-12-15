//! In-process H.264 video decoder for YouTube fragmented MP4 streams using `openh264`.
//!
//! Eliminates `ffmpeg` completely: parses `moov`/`avcC` + `sidx` + `moof`/`mdat` boxes directly
//! in safe Rust, decodes H.264 frames via OpenH264, converts YUV420 -> letterboxed 640×360 BGRA
//! for GPUI and optional JPEG for the OBS Browser Source overlay, paced by the master audio clock.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use gpui_kit::RenderImage;
use image::codecs::jpeg::JpegEncoder;
use image::{ExtendedColorType, Frame, RgbaImage};
use openh264::OpenH264API;
use openh264::decoder::{Decoder, DecoderConfig, Flush};
use openh264::formats::YUVSource;
use smallvec::SmallVec;
use tokio::sync::{broadcast, watch};

use crate::innertube::ResolvedVideo;
use crate::player::{PlaybackClock, VIDEO_HEIGHT, VIDEO_WIDTH};
use crate::stream::fetch_exact_range;

const OVERLAY_JPEG_QUALITY: u8 = 82;
/// Skip YUV->RGB conversion when a frame is more than 60 ms behind the audio clock.
const MAX_FRAME_LATE_SECS: f64 = 0.06;

#[derive(Debug, Clone)]
pub struct Mp4VideoInit {
    pub sps_pps_annex_b: Vec<u8>,
    pub nal_len_size: usize,
    pub timescale: u32,
    pub default_sample_duration: u32,
    pub default_sample_size: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SidxSegment {
    pub byte_start: u64,
    pub byte_end: u64,
    pub start_secs: f64,
    pub duration_secs: f64,
}

#[derive(Debug, Clone)]
struct FragmentSample {
    data_offset: usize,
    size: usize,
    pts_secs: f64,
}

/// Runs the in-process H.264 fragmented-MP4 video pipeline synchronized to `clock`.
#[allow(clippy::too_many_arguments)]
pub async fn run_h264_video_pipeline(
    http: reqwest::Client,
    video: ResolvedVideo,
    start_position_secs: f64,
    clock: Arc<PlaybackClock>,
    video_cancelled: Arc<AtomicBool>,
    render_ui_video: Arc<AtomicBool>,
    video_frame_tx: watch::Sender<Option<Arc<RenderImage>>>,
    overlay_frame_tx: broadcast::Sender<Arc<Vec<u8>>>,
    latest_jpeg_tx: watch::Sender<Option<Arc<Vec<u8>>>>,
) -> Result<()> {
    if video.init_end == 0 || video.index_range.1 <= video.index_range.0 {
        bail!("video stream missing fragmented MP4 init/index ranges");
    }

    let is_stopped = |clock: &PlaybackClock, vcancel: &AtomicBool| -> bool {
        clock.is_cancelled() || vcancel.load(Ordering::Relaxed)
    };

    if is_stopped(&clock, &video_cancelled) {
        return Ok(());
    }

    let cookie = video.cookie_header.as_deref();
    let header_end = video.init_end.max(video.index_range.1);
    let header_bytes = fetch_exact_range(
        &http,
        &video.url,
        0,
        header_end,
        &video.user_agent,
        cookie,
        &video_cancelled,
    )
    .await
    .context("fetch video init + sidx header")?;

    let init_slice = header_bytes
        .get(..=(video.init_end as usize))
        .context("truncated video init segment")?;
    let init = parse_mp4_init(init_slice).context("parse video moov/avcC init segment")?;

    let sidx_slice = header_bytes
        .get((video.index_range.0 as usize)..=(video.index_range.1 as usize))
        .context("truncated video sidx box")?;
    let segments =
        parse_sidx(sidx_slice, video.index_range.1 + 1).context("parse video sidx index")?;
    if segments.is_empty() {
        bail!("video sidx contained no segments");
    }

    // Re-read live audio clock after init fetch so toggling video on mid-track jumps right to the
    // current playback position instead of starting behind.
    let live_start = start_position_secs.max(clock.position_secs());
    let start_idx = segments
        .iter()
        .rposition(|seg| seg.start_secs <= live_start + 0.05)
        .unwrap_or(0);

    let rt = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || -> Result<()> {
        let mut decoder = Decoder::with_api_config(
            OpenH264API::from_source(),
            DecoderConfig::new().flush_after_decode(Flush::NoFlush),
        )
        .context("initialize OpenH264 decoder")?;
        // Feed SPS/PPS parameter sets first.
        let _ = decoder.decode(&init.sps_pps_annex_b);

        let mut annex_b = Vec::with_capacity(64 * 1024);
        let mut bgra_buf = vec![0u8; (VIDEO_WIDTH as usize) * (VIDEO_HEIGHT as usize) * 4];
        let mut rgb_buf = vec![0u8; (VIDEO_WIDTH as usize) * (VIDEO_HEIGHT as usize) * 3];
        let mut emitted_first = false;
        let mut pts_heap: BinaryHeap<Reverse<u64>> = BinaryHeap::new();

        for seg in &segments[start_idx..] {
            if is_stopped(&clock, &video_cancelled) {
                break;
            }
            if !render_ui_video.load(Ordering::Relaxed) && overlay_frame_tx.receiver_count() == 0 {
                break;
            }
            let frag = rt.block_on(fetch_exact_range(
                &http,
                &video.url,
                seg.byte_start,
                seg.byte_end,
                &video.user_agent,
                video.cookie_header.as_deref(),
                &video_cancelled,
            ))?;
            if is_stopped(&clock, &video_cancelled) {
                break;
            }

            let samples = parse_moof_mdat(&frag, &init)?;
            for sample in samples {
                if is_stopped(&clock, &video_cancelled) {
                    break;
                }
                while clock.is_paused() && !is_stopped(&clock, &video_cancelled) {
                    std::thread::sleep(Duration::from_millis(25));
                }
                if is_stopped(&clock, &video_cancelled) {
                    break;
                }

                let Some(raw_sample) =
                    frag.get(sample.data_offset..sample.data_offset + sample.size)
                else {
                    continue;
                };
                convert_avcc_to_annex_b(raw_sample, init.nal_len_size, &mut annex_b);
                if annex_b.is_empty() {
                    continue;
                }

                let pts_us = (sample.pts_secs.max(0.0) * 1_000_000.0) as u64;
                pts_heap.push(Reverse(pts_us));

                let decoded = match decoder.decode(&annex_b) {
                    Ok(Some(yuv)) => yuv,
                    Ok(None) => continue,
                    Err(err) => {
                        let _ = pts_heap.pop();
                        tracing::debug!(error = %err, "OpenH264 frame decode skipped");
                        continue;
                    }
                };

                let display_pts_secs = pts_heap
                    .pop()
                    .map(|Reverse(us)| us as f64 / 1_000_000.0)
                    .unwrap_or(sample.pts_secs);

                // Wait until audio clock catches up before presenting this decoded frame.
                let now_pos = clock.position_secs();
                if display_pts_secs > now_pos + 0.005 {
                    let mut wait_secs = display_pts_secs - now_pos;
                    while wait_secs > 0.005 && !is_stopped(&clock, &video_cancelled) {
                        if clock.is_paused() {
                            std::thread::sleep(Duration::from_millis(25));
                        } else {
                            let step = wait_secs.min(0.03);
                            std::thread::sleep(Duration::from_secs_f64(step));
                        }
                        wait_secs = display_pts_secs - clock.position_secs();
                    }
                }
                if is_stopped(&clock, &video_cancelled) {
                    break;
                }

                // Drop late frames before expensive YUV->BGRA conversion (still decoded so H.264
                // reference frames stay intact!), except always show the very first frame immediately.
                if emitted_first && clock.position_secs() - display_pts_secs > MAX_FRAME_LATE_SECS {
                    continue;
                }
                emitted_first = true;

                let ui_enabled = render_ui_video.load(Ordering::Relaxed);
                let has_overlay = overlay_frame_tx.receiver_count() > 0;
                if !ui_enabled && !has_overlay {
                    break;
                }

                yuv420_to_letterboxed_bgra(&decoded, &mut bgra_buf, VIDEO_WIDTH, VIDEO_HEIGHT);

                if ui_enabled
                    && !is_stopped(&clock, &video_cancelled)
                    && render_ui_video.load(Ordering::Relaxed)
                    && let Some(img) =
                        RgbaImage::from_raw(VIDEO_WIDTH, VIDEO_HEIGHT, bgra_buf.clone())
                {
                    let render_image =
                        Arc::new(RenderImage::new(SmallVec::from_elem(Frame::new(img), 1)));
                    let _ = video_frame_tx.send(Some(render_image));
                }

                broadcast_overlay_jpeg(&bgra_buf, &mut rgb_buf, &overlay_frame_tx, &latest_jpeg_tx);
            }
        }
        if !render_ui_video.load(Ordering::Relaxed) || is_stopped(&clock, &video_cancelled) {
            let _ = video_frame_tx.send(None);
        }
        Ok(())
    })
    .await
    .context("video decoder thread panicked")?
}

fn broadcast_overlay_jpeg(
    bgra: &[u8],
    rgb_buf: &mut [u8],
    overlay_tx: &broadcast::Sender<Arc<Vec<u8>>>,
    latest_jpeg_tx: &watch::Sender<Option<Arc<Vec<u8>>>>,
) {
    if overlay_tx.receiver_count() == 0 {
        return;
    }
    let (dst_chunks, _) = rgb_buf.as_chunks_mut::<3>();
    let (src_chunks, _) = bgra.as_chunks::<4>();
    for (dst, src) in dst_chunks.iter_mut().zip(src_chunks.iter()) {
        dst[0] = src[2]; // R
        dst[1] = src[1]; // G
        dst[2] = src[0]; // B
    }
    let mut jpeg = Vec::with_capacity(48 * 1024);
    let mut encoder = JpegEncoder::new_with_quality(&mut jpeg, OVERLAY_JPEG_QUALITY);
    if encoder
        .encode(rgb_buf, VIDEO_WIDTH, VIDEO_HEIGHT, ExtendedColorType::Rgb8)
        .is_ok()
    {
        let arc = Arc::new(jpeg);
        let _ = latest_jpeg_tx.send(Some(Arc::clone(&arc)));
        let _ = overlay_tx.send(arc);
    }
}

/// Converts OpenH264 YUV420 planar frame to letterboxed `dst_w × dst_h` BGRA (BT.709 TV range),
/// matching GPUI `RenderImage` BGRA channel order and `#111111` pillarbox/letterbox bars.
fn yuv420_to_letterboxed_bgra<Y: YUVSource>(yuv: &Y, dst: &mut [u8], dst_w: u32, dst_h: u32) {
    let (src_w, src_h) = yuv.dimensions();
    if src_w == 0 || src_h == 0 {
        return;
    }
    let (y_stride, u_stride, v_stride) = yuv.strides();
    let y_plane = yuv.y();
    let u_plane = yuv.u();
    let v_plane = yuv.v();

    let dw = dst_w as usize;
    let dh = dst_h as usize;

    // Fit source into dst preserving aspect ratio.
    let (fit_w, fit_h) = if src_w * dh >= src_h * dw {
        (dw, ((src_h * dw) / src_w).clamp(1, dh))
    } else {
        (((src_w * dh) / src_h).clamp(1, dw), dh)
    };
    let ox = (dw - fit_w) / 2;
    let oy = (dh - fit_h) / 2;

    // Fill background with #111111 (BGRA = 0x11, 0x11, 0x11, 0xFF).
    for px in dst.as_chunks_mut::<4>().0 {
        px[0] = 0x11;
        px[1] = 0x11;
        px[2] = 0x11;
        px[3] = 0xFF;
    }

    for dy in 0..fit_h {
        let sy = (dy * src_h) / fit_h;
        let y_row = sy * y_stride;
        let uv_row_u = (sy / 2) * u_stride;
        let uv_row_v = (sy / 2) * v_stride;
        let dst_row = (oy + dy) * dw;

        for dx in 0..fit_w {
            let sx = (dx * src_w) / fit_w;
            let y_val = i32::from(*y_plane.get(y_row + sx).unwrap_or(&16));
            let u_val = i32::from(*u_plane.get(uv_row_u + (sx / 2)).unwrap_or(&128)) - 128;
            let v_val = i32::from(*v_plane.get(uv_row_v + (sx / 2)).unwrap_or(&128)) - 128;

            // Fixed-point BT.709 limited-range YUV -> RGB (16-bit fractional precision).
            let c = (y_val - 16).max(0) * 76_309;
            let r = ((c + 117_489 * v_val + 32_768) >> 16).clamp(0, 255) as u8;
            let g = ((c - 13_954 * u_val - 34_903 * v_val + 32_768) >> 16).clamp(0, 255) as u8;
            let b = ((c + 138_438 * u_val + 32_768) >> 16).clamp(0, 255) as u8;

            let out = (dst_row + ox + dx) * 4;
            if let Some(slot) = dst.get_mut(out..out + 4) {
                slot[0] = b;
                slot[1] = g;
                slot[2] = r;
                slot[3] = 255;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Minimal ISO BMFF (fragmented MP4) box parser — zero external C deps
// ---------------------------------------------------------------------------

fn be16(b: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(off..off + 2)?.try_into().ok()?))
}

fn be32(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(off..off + 4)?.try_into().ok()?))
}

fn be64(b: &[u8], off: usize) -> Option<u64> {
    Some(u64::from_be_bytes(b.get(off..off + 8)?.try_into().ok()?))
}

fn iter_boxes(buf: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8], usize)> {
    let mut pos = 0usize;
    std::iter::from_fn(move || {
        if pos + 8 > buf.len() {
            return None;
        }
        let raw_size = be32(buf, pos)? as usize;
        let kind: [u8; 4] = buf.get(pos + 4..pos + 8)?.try_into().ok()?;
        let (header_len, total_size) = if raw_size == 1 {
            let ext = be64(buf, pos + 8)? as usize;
            (16, ext)
        } else if raw_size == 0 {
            (8, buf.len() - pos)
        } else {
            (8, raw_size)
        };
        if total_size < header_len || pos + total_size > buf.len() {
            return None;
        }
        let body = &buf[pos + header_len..pos + total_size];
        let box_start = pos;
        pos += total_size;
        Some((kind, body, box_start))
    })
}

fn find_box<'a>(buf: &'a [u8], path: &[&[u8; 4]]) -> Option<&'a [u8]> {
    let (head, rest) = path.split_first()?;
    let (_, body, _) = iter_boxes(buf).find(|(k, _, _)| k == *head)?;
    if rest.is_empty() {
        Some(body)
    } else {
        find_box(body, rest)
    }
}

/// Parses `moov` init segment for timescale, defaults, and `avcC` SPS/PPS parameter sets.
pub fn parse_mp4_init(init_bytes: &[u8]) -> Result<Mp4VideoInit> {
    let mdhd = find_box(init_bytes, &[b"moov", b"trak", b"mdia", b"mdhd"])
        .context("missing moov/trak/mdia/mdhd")?;
    let mdhd_ver = *mdhd.first().context("empty mdhd")?;
    let timescale = if mdhd_ver == 1 {
        be32(mdhd, 20).context("short v1 mdhd")?
    } else {
        be32(mdhd, 12).context("short v0 mdhd")?
    };
    if timescale == 0 {
        bail!("zero video timescale");
    }

    let (default_sample_duration, default_sample_size) =
        if let Some(trex) = find_box(init_bytes, &[b"moov", b"mvex", b"trex"]) {
            (be32(trex, 12).unwrap_or(0), be32(trex, 16).unwrap_or(0))
        } else {
            (0, 0)
        };

    let stsd = find_box(
        init_bytes,
        &[b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stsd"],
    )
    .context("missing stsd box")?;
    // FullBox header (4) + entry_count (4) = 8 bytes before sample entry box (`avc1`/`avc3`).
    let entries = stsd.get(8..).context("short stsd")?;
    let (_, sample_entry, _) = iter_boxes(entries)
        .find(|(k, _, _)| k == b"avc1" || k == b"avc3")
        .context("no avc1/avc3 entry in stsd")?;
    // VisualSampleEntry has 78 fixed bytes before child boxes (avcC, etc.).
    let child_boxes = sample_entry.get(78..).context("short avc1 sample entry")?;
    let avcc = find_box(child_boxes, &[b"avcC"]).context("missing avcC box")?;
    let (nal_len_size, sps_pps_annex_b) = parse_avcc(avcc)?;

    Ok(Mp4VideoInit {
        sps_pps_annex_b,
        nal_len_size,
        timescale,
        default_sample_duration,
        default_sample_size,
    })
}

fn parse_avcc(avcc: &[u8]) -> Result<(usize, Vec<u8>)> {
    if avcc.len() < 7 {
        bail!("avcC box too short");
    }
    let nal_len_size = usize::from((avcc[4] & 0x03) + 1);
    let num_sps = usize::from(avcc[5] & 0x1F);
    let mut off = 6usize;
    let mut out = Vec::with_capacity(128);

    for _ in 0..num_sps {
        let len = usize::from(be16(avcc, off).context("truncated avcC SPS length")?);
        off += 2;
        let nal = avcc.get(off..off + len).context("truncated avcC SPS NAL")?;
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(nal);
        off += len;
    }

    let num_pps = usize::from(*avcc.get(off).context("missing avcC PPS count")?);
    off += 1;
    for _ in 0..num_pps {
        let len = usize::from(be16(avcc, off).context("truncated avcC PPS length")?);
        off += 2;
        let nal = avcc.get(off..off + len).context("truncated avcC PPS NAL")?;
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(nal);
        off += len;
    }

    Ok((nal_len_size, out))
}

/// Parses an ISO BMFF `sidx` (Segment Index) box into byte-addressed timed segments.
pub fn parse_sidx(sidx_box: &[u8], sidx_end_offset: u64) -> Result<Vec<SidxSegment>> {
    let (_, body, _) = iter_boxes(sidx_box)
        .find(|(k, _, _)| k == b"sidx")
        .context("missing sidx box")?;
    let version = *body.first().context("empty sidx")?;
    let timescale = be32(body, 8).context("short sidx timescale")?;
    if timescale == 0 {
        bail!("zero sidx timescale");
    }
    let (earliest_pts, first_offset, mut off) = if version == 0 {
        (
            u64::from(be32(body, 12).context("short v0 sidx")?),
            u64::from(be32(body, 16).context("short v0 sidx")?),
            20usize,
        )
    } else {
        (
            be64(body, 12).context("short v1 sidx")?,
            be64(body, 20).context("short v1 sidx")?,
            28usize,
        )
    };
    // Skip reserved u16, read reference_count u16.
    let ref_count = usize::from(be16(body, off + 2).context("short sidx count")?);
    off += 4;

    let mut cur_byte = sidx_end_offset + first_offset;
    let mut cur_pts = earliest_pts;
    let mut out = Vec::with_capacity(ref_count);
    for _ in 0..ref_count {
        let word0 = be32(body, off).context("truncated sidx ref")?;
        let duration = be32(body, off + 4).context("truncated sidx dur")?;
        off += 12;
        let ref_size = u64::from(word0 & 0x7FFF_FFFF);
        if ref_size == 0 {
            continue;
        }
        let start_secs = cur_pts as f64 / f64::from(timescale);
        let duration_secs = f64::from(duration) / f64::from(timescale);
        out.push(SidxSegment {
            byte_start: cur_byte,
            byte_end: cur_byte + ref_size - 1,
            start_secs,
            duration_secs,
        });
        cur_byte += ref_size;
        cur_pts += u64::from(duration);
    }
    Ok(out)
}

fn parse_moof_mdat(frag: &[u8], init: &Mp4VideoInit) -> Result<Vec<FragmentSample>> {
    let (_, moof, moof_start) = iter_boxes(frag)
        .find(|(k, _, _)| k == b"moof")
        .context("missing moof box in fragment")?;
    let traf = find_box(moof, &[b"traf"]).context("missing traf box")?;

    let mut def_dur = init.default_sample_duration;
    let mut def_size = init.default_sample_size;
    if let Some(tfhd) = find_box(traf, &[b"tfhd"])
        && tfhd.len() >= 8
    {
        let flags = (u32::from(tfhd[1]) << 16) | (u32::from(tfhd[2]) << 8) | u32::from(tfhd[3]);
        let mut off = 8usize;
        if flags & 0x000001 != 0 {
            off += 8; // base_data_offset
        }
        if flags & 0x000002 != 0 {
            off += 4; // sample_description_index
        }
        if flags & 0x000008 != 0 {
            def_dur = be32(tfhd, off).unwrap_or(def_dur);
            off += 4;
        }
        if flags & 0x000010 != 0 {
            def_size = be32(tfhd, off).unwrap_or(def_size);
        }
    }

    let mut decode_time: u64 = 0;
    if let Some(tfdt) = find_box(traf, &[b"tfdt"])
        && !tfdt.is_empty()
    {
        decode_time = if tfdt[0] == 1 {
            be64(tfdt, 4).unwrap_or(0)
        } else {
            u64::from(be32(tfdt, 4).unwrap_or(0))
        };
    }

    let trun = find_box(traf, &[b"trun"]).context("missing trun box")?;
    if trun.len() < 8 {
        bail!("short trun box");
    }
    let trun_ver = trun[0];
    let flags = (u32::from(trun[1]) << 16) | (u32::from(trun[2]) << 8) | u32::from(trun[3]);
    let sample_count = be32(trun, 4).unwrap_or(0) as usize;
    let mut off = 8usize;

    let mut data_cursor = if flags & 0x000001 != 0 {
        let rel = be32(trun, off).context("short trun data_offset")? as i32;
        off += 4;
        (moof_start as i64 + i64::from(rel)).max(0) as usize
    } else {
        // Fallback: start of mdat payload.
        iter_boxes(frag)
            .find(|(k, _, _)| k == b"mdat")
            .map(|(_, _, start)| start + 8)
            .unwrap_or(0)
    };
    if flags & 0x000004 != 0 {
        off += 4; // first_sample_flags
    }

    let mut samples = Vec::with_capacity(sample_count);
    for _ in 0..sample_count {
        let dur = if flags & 0x000100 != 0 {
            let v = be32(trun, off).unwrap_or(def_dur);
            off += 4;
            v
        } else {
            def_dur
        };
        let size = if flags & 0x000200 != 0 {
            let v = be32(trun, off).unwrap_or(def_size);
            off += 4;
            v
        } else {
            def_size
        } as usize;
        if flags & 0x000400 != 0 {
            off += 4; // sample_flags
        }
        let cto: i64 = if flags & 0x000800 != 0 {
            let raw = be32(trun, off).unwrap_or(0);
            off += 4;
            if trun_ver == 0 {
                i64::from(raw)
            } else {
                i64::from(raw as i32)
            }
        } else {
            0
        };

        let pts_ticks = (decode_time as i64).saturating_add(cto).max(0) as u64;
        let pts_secs = pts_ticks as f64 / f64::from(init.timescale);
        samples.push(FragmentSample {
            data_offset: data_cursor,
            size,
            pts_secs,
        });
        data_cursor = data_cursor.saturating_add(size);
        decode_time = decode_time.saturating_add(u64::from(dur));
    }

    Ok(samples)
}

fn convert_avcc_to_annex_b(sample: &[u8], nal_len_size: usize, out: &mut Vec<u8>) {
    out.clear();
    let mut pos = 0usize;
    while pos + nal_len_size <= sample.len() {
        let mut nal_len = 0usize;
        for &b in &sample[pos..pos + nal_len_size] {
            nal_len = (nal_len << 8) | usize::from(b);
        }
        pos += nal_len_size;
        if nal_len == 0 || pos + nal_len > sample.len() {
            break;
        }
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(&sample[pos..pos + nal_len]);
        pos += nal_len;
    }
}

/// Ensures the current clock helper is visible to `video.rs` without leaking internals.
#[allow(dead_code)]
fn _clock_check(clock: &PlaybackClock) -> bool {
    clock.cancelled.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_avcc_length_prefixed_nals_to_annex_b() {
        let sample = [0, 0, 0, 3, 0x65, 0xAA, 0xBB, 0, 0, 0, 2, 0x41, 0xCC];
        let mut out = Vec::new();
        convert_avcc_to_annex_b(&sample, 4, &mut out);
        assert_eq!(
            out,
            vec![0, 0, 0, 1, 0x65, 0xAA, 0xBB, 0, 0, 0, 1, 0x41, 0xCC]
        );
    }

    #[test]
    fn parses_v0_sidx_segments() -> Result<()> {
        // Minimal v0 sidx with 2 references (timescale=1000, earliest_pts=0, first_offset=0).
        let mut body = Vec::new();
        body.extend_from_slice(&[0, 0, 0, 0]); // version=0, flags=0
        body.extend_from_slice(&1u32.to_be_bytes()); // reference_ID
        body.extend_from_slice(&1000u32.to_be_bytes()); // timescale
        body.extend_from_slice(&0u32.to_be_bytes()); // earliest_presentation_time
        body.extend_from_slice(&0u32.to_be_bytes()); // first_offset
        body.extend_from_slice(&0u16.to_be_bytes()); // reserved
        body.extend_from_slice(&2u16.to_be_bytes()); // reference_count
        // ref 0: size=500, dur=5000ms
        body.extend_from_slice(&500u32.to_be_bytes());
        body.extend_from_slice(&5000u32.to_be_bytes());
        body.extend_from_slice(&0u32.to_be_bytes());
        // ref 1: size=700, dur=5000ms
        body.extend_from_slice(&700u32.to_be_bytes());
        body.extend_from_slice(&5000u32.to_be_bytes());
        body.extend_from_slice(&0u32.to_be_bytes());

        let total = (8 + body.len()) as u32;
        let mut box_bytes = Vec::new();
        box_bytes.extend_from_slice(&total.to_be_bytes());
        box_bytes.extend_from_slice(b"sidx");
        box_bytes.extend_from_slice(&body);

        let segs = parse_sidx(&box_bytes, 1000)?;
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0].byte_start, 1000);
        assert_eq!(segs[0].byte_end, 1499);
        assert!((segs[0].start_secs - 0.0).abs() < f64::EPSILON);
        assert_eq!(segs[1].byte_start, 1500);
        assert_eq!(segs[1].byte_end, 2199);
        assert!((segs[1].start_secs - 5.0).abs() < f64::EPSILON);
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "live diagnostic test on r6L-GUOAhGo"]
    async fn live_diag_r6l_video_segments() -> Result<()> {
        let data_dir = directories::ProjectDirs::from("app", "twir", "twir-desktop")
            .context("project dirs")?
            .data_local_dir()
            .join("media_cache");
        let resolver = crate::innertube::InnerTubeResolver::new(&data_dir);
        let cfile = data_dir
            .parent()
            .unwrap_or(&data_dir)
            .join("youtube-cookies.txt");
        let t0 = std::time::Instant::now();
        let track = resolver
            .resolve("r6L-GUOAhGo", true, 480, "zen", &cfile)
            .await?;
        eprintln!(
            "Resolved r6L-GUOAhGo in {} ms (source={}, has_video={})",
            t0.elapsed().as_millis(),
            track.source,
            track.video.is_some()
        );
        let v = track.video.context("no video resolved")?;
        eprintln!(
            "Video init_end={} index_range={:?}",
            v.init_end, v.index_range
        );
        let never = AtomicBool::new(false);
        let header = fetch_exact_range(
            resolver.http(),
            &v.url,
            0,
            v.init_end.max(v.index_range.1),
            &v.user_agent,
            v.cookie_header.as_deref(),
            &never,
        )
        .await?;
        eprintln!("Header bytes: {}", header.len());
        let init = parse_mp4_init(&header[..=(v.init_end as usize)])?;
        eprintln!(
            "Init: timescale={} nal_len={} def_dur={} def_size={} sps_pps_len={}",
            init.timescale,
            init.nal_len_size,
            init.default_sample_duration,
            init.default_sample_size,
            init.sps_pps_annex_b.len()
        );
        let segs = parse_sidx(
            &header[(v.index_range.0 as usize)..=(v.index_range.1 as usize)],
            v.index_range.1 + 1,
        )?;
        eprintln!(
            "Segments: {}, seg0={:?}, seg1={:?}, seg2={:?}",
            segs.len(),
            segs.first(),
            segs.get(1),
            segs.get(2)
        );
        let mut decoder = Decoder::with_api_config(
            OpenH264API::from_source(),
            DecoderConfig::new().flush_after_decode(Flush::NoFlush),
        )?;
        let r0 = decoder.decode(&init.sps_pps_annex_b);
        eprintln!(
            "SPS/PPS decode result: {:?}",
            r0.as_ref().map(|o| o.is_some())
        );

        let mut annex_b = Vec::new();
        for (idx, seg) in segs.iter().take(3).enumerate() {
            let frag = fetch_exact_range(
                resolver.http(),
                &v.url,
                seg.byte_start,
                seg.byte_end,
                &v.user_agent,
                v.cookie_header.as_deref(),
                &never,
            )
            .await?;
            let samples = parse_moof_mdat(&frag, &init)?;
            let mut ok_frames = 0usize;
            let mut none_frames = 0usize;
            let mut err_frames = 0usize;
            let mut first_err: Option<String> = None;
            for s in &samples {
                if let Some(raw) = frag.get(s.data_offset..s.data_offset + s.size) {
                    convert_avcc_to_annex_b(raw, init.nal_len_size, &mut annex_b);
                    match decoder.decode(&annex_b) {
                        Ok(Some(_)) => ok_frames += 1,
                        Ok(None) => none_frames += 1,
                        Err(e) => {
                            err_frames += 1;
                            if first_err.is_none() {
                                first_err = Some(e.to_string());
                            }
                        }
                    }
                }
            }
            eprintln!(
                "Seg #{idx} ({} bytes): samples={} ok={} none={} err={} first_err={:?} first_pts={:?} last_pts={:?}",
                frag.len(),
                samples.len(),
                ok_frames,
                none_frames,
                err_frames,
                first_err,
                samples.first().map(|s| s.pts_secs),
                samples.last().map(|s| s.pts_secs),
            );
            assert_eq!(err_frames, 0, "expected zero OpenH264 errors on seg #{idx}");
            assert!(ok_frames > 0, "expected decoded frames on seg #{idx}");
        }
        Ok(())
    }
}
