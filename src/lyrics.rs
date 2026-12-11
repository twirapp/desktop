//! Time-synced lyrics fetcher (LRCLIB) and LRC parser for Cinema Lyrics Mode & OBS overlay.

use std::time::Duration;

use reqwest::Client;
use serde::Deserialize;

use crate::updater::APP_VERSION;

const LRCLIB_BASE: &str = "https://lrclib.net/api";
const LYRICS_HTTP_TIMEOUT: Duration = Duration::from_secs(10);
/// Slight visual lead so the highlighted line feels snappy on beat transitions.
const SYNC_LEAD_SECS: f64 = 0.15;

#[derive(Debug, Clone, PartialEq)]
pub struct LyricLine {
    pub time_secs: f64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LyricsTrack {
    pub track_name: String,
    pub artist_name: String,
    pub album_name: Option<String>,
    pub duration_secs: Option<f64>,
    pub instrumental: bool,
    pub synced: Vec<LyricLine>,
    pub plain: Vec<String>,
}

impl LyricsTrack {
    pub fn has_synced(&self) -> bool {
        !self.synced.is_empty()
    }

    pub fn has_plain(&self) -> bool {
        !self.plain.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedTrackQuery {
    pub artist: Option<String>,
    pub track: String,
    pub full_query: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LrcLibItem {
    #[serde(default)]
    track_name: String,
    #[serde(default)]
    artist_name: String,
    album_name: Option<String>,
    duration: Option<f64>,
    #[serde(default)]
    instrumental: bool,
    plain_lyrics: Option<String>,
    synced_lyrics: Option<String>,
}

/// Cleans common YouTube title noise (`(Official Video)`, `[Lyrics]`, `| Channel`, etc.)
/// and splits `Artist - Track` when a dash separator is present.
pub fn parse_youtube_title(raw: &str) -> ParsedTrackQuery {
    let mut cleaned = raw.trim().to_owned();

    // Drop trailing pipe-delimited channel/label suffixes (`Song | Official Channel`).
    if let Some((head, _)) = cleaned.split_once(" | ") {
        let head = head.trim();
        if head.chars().count() >= 3 {
            cleaned = head.to_owned();
        }
    }

    // Strip common noise parenthetical / bracketed tags.
    cleaned = strip_noise_brackets(&cleaned);

    // Collapse repeated whitespace.
    let normalized = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");

    // Try splitting `Artist - Track` across common dash separators.
    for sep in [" - ", " – ", " — ", " ― "] {
        if let Some((left, right)) = normalized.split_once(sep) {
            let artist = left.trim();
            let track = strip_feat_suffix(right.trim());
            if !artist.is_empty() && !track.is_empty() {
                let full_query = format!("{artist} {track}");
                return ParsedTrackQuery {
                    artist: Some(artist.to_owned()),
                    track,
                    full_query,
                };
            }
        }
    }

    let track = strip_feat_suffix(&normalized);
    ParsedTrackQuery {
        artist: None,
        track: track.clone(),
        full_query: track,
    }
}

fn strip_noise_brackets(input: &str) -> String {
    const NOISE_KEYWORDS: &[&str] = &[
        "official",
        "video",
        "audio",
        "lyric",
        "lyrics",
        "visualizer",
        "music video",
        "clip",
        "клип",
        "премьера",
        "аудио",
        "текст",
        "hd",
        "4k",
        "hq",
        "mv",
        "m/v",
        "explicit",
        "clean",
        "remaster",
        "live",
        "full",
        "prod.",
        "prod ",
        "feat.",
        "feat ",
        "ft.",
        "ft ",
        "sped up",
        "slowed",
        "reverb",
        "bass boosted",
        "cover",
        "vocal",
        "acoustic",
        "guitar",
        "piano",
        "drum",
        "violin",
        "karaoke",
        "instrumental",
        "remix",
        "mashup",
        "bootleg",
        "nightcore",
        "unplugged",
        "кавер",
        "акустика",
        "перевод",
        "amv",
        "sub esp",
        "rus sub",
    ];

    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        let open = chars[i];
        let close = match open {
            '(' => Some(')'),
            '[' => Some(']'),
            '【' => Some('】'),
            _ => None,
        };

        if let Some(expected_close) = close
            && let Some(end_rel) = chars[i + 1..].iter().position(|&c| c == expected_close)
        {
            let inner: String = chars[i + 1..i + 1 + end_rel].iter().collect();
            let lower = inner.to_lowercase();
            let is_noise = NOISE_KEYWORDS.iter().any(|kw| lower.contains(kw))
                || lower.trim().chars().all(|c| c.is_ascii_digit() || c == ' ');
            if is_noise {
                i = i + 2 + end_rel;
                continue;
            }
        }

        out.push(open);
        i += 1;
    }

    out
}

fn strip_feat_suffix(input: &str) -> String {
    let lower = input.to_lowercase();
    for marker in [" feat. ", " feat ", " ft. ", " ft "] {
        if let Some(idx) = lower.find(marker) {
            let trimmed = input[..idx].trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
    }
    input.trim().to_owned()
}

/// Parses standard LRC format (`[mm:ss.xx] text`, including multi-timestamp lines).
pub fn parse_lrc(lrc: &str) -> Vec<LyricLine> {
    let mut lines = Vec::new();

    for raw_line in lrc.lines() {
        let mut rest = raw_line.trim();
        let mut timestamps = Vec::new();

        while let Some(after_open) = rest.strip_prefix('[') {
            let Some(close_idx) = after_open.find(']') else {
                break;
            };
            let tag = &after_open[..close_idx];
            let Some(secs) = parse_lrc_timestamp(tag) else {
                // Metadata tag like `[ar:Artist]` — skip the whole line if no timestamps parsed.
                if timestamps.is_empty() {
                    rest = "";
                }
                break;
            };
            timestamps.push(secs);
            rest = after_open[close_idx + 1..].trim_start();
        }

        let text = rest.trim();
        if timestamps.is_empty() || text.is_empty() {
            continue;
        }
        for time_secs in timestamps {
            lines.push(LyricLine {
                time_secs,
                text: text.to_owned(),
            });
        }
    }

    lines.sort_by(|a, b| a.time_secs.total_cmp(&b.time_secs));
    lines
}

fn parse_lrc_timestamp(tag: &str) -> Option<f64> {
    let (mins_str, secs_str) = tag.trim().split_once(':')?;
    let mins: f64 = mins_str.parse().ok()?;
    let secs: f64 = secs_str.parse().ok()?;
    if mins < 0.0 || secs < 0.0 || !mins.is_finite() || !secs.is_finite() {
        return None;
    }
    Some(mins * 60.0 + secs)
}

/// Returns the active lyric line index for the given playback position (seconds).
pub fn active_line_index(lines: &[LyricLine], position_secs: f64) -> Option<usize> {
    if lines.is_empty() {
        return None;
    }
    let target = (position_secs + SYNC_LEAD_SECS).max(0.0);
    let pos = lines.partition_point(|line| line.time_secs <= target);
    pos.checked_sub(1)
}

/// Fetches synced (or plain fallback) lyrics from LRCLIB for a YouTube title or manual query.
pub async fn fetch_lyrics(
    raw_query: &str,
    duration_secs: Option<i64>,
) -> Result<Option<LyricsTrack>, String> {
    let parsed = parse_youtube_title(raw_query);
    if parsed.full_query.is_empty() {
        return Ok(None);
    }

    let client = Client::builder()
        .timeout(LYRICS_HTTP_TIMEOUT)
        .user_agent(format!("TwirDesktop/{APP_VERSION} (https://twir.app)"))
        .build()
        .map_err(|err| format!("HTTP client error: {err}"))?;

    // 1. Exact lookup when we have both artist and track name.
    if let Some(artist) = &parsed.artist {
        let mut params = vec![
            ("track_name", parsed.track.clone()),
            ("artist_name", artist.clone()),
        ];
        if let Some(dur) = duration_secs.filter(|&d| d > 0) {
            params.push(("duration", dur.to_string()));
        }
        if let Ok(resp) = client
            .get(format!("{LRCLIB_BASE}/get"))
            .query(&params)
            .send()
            .await
            && resp.status().is_success()
            && let Ok(item) = resp.json::<LrcLibItem>().await
        {
            let track = item_to_track(item);
            if track.has_synced() || track.instrumental {
                return Ok(Some(track));
            }
        }
    }

    // 2. Full-text search via `/api/search?q=...` (also catches swapped artist/track entries).
    let candidates = search_lrclib(&client, &parsed.full_query).await?;
    if let Some(best) = pick_best_candidate(candidates, &parsed, duration_secs) {
        return Ok(Some(best));
    }

    if parsed.artist.is_some() && parsed.track != parsed.full_query {
        let fallback = search_lrclib(&client, &parsed.track).await?;
        return Ok(pick_best_candidate(fallback, &parsed, duration_secs));
    }

    Ok(None)
}

async fn search_lrclib(client: &Client, query: &str) -> Result<Vec<LrcLibItem>, String> {
    let resp = client
        .get(format!("{LRCLIB_BASE}/search"))
        .query(&[("q", query)])
        .send()
        .await
        .map_err(|err| format!("LRCLIB request failed: {err}"))?;

    if !resp.status().is_success() {
        return Err(format!("LRCLIB returned HTTP {}", resp.status().as_u16()));
    }

    resp.json::<Vec<LrcLibItem>>()
        .await
        .map_err(|err| format!("Invalid LRCLIB response: {err}"))
}

fn tokenize_words(input: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    for ch in input.chars() {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                current.push(lc);
            }
        } else if !current.is_empty() {
            words.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

fn pick_best_candidate(
    candidates: Vec<LrcLibItem>,
    query: &ParsedTrackQuery,
    duration_secs: Option<i64>,
) -> Option<LyricsTrack> {
    let target_dur = duration_secs.filter(|&d| d > 0).map(|d| d as f64);

    candidates
        .into_iter()
        .map(item_to_track)
        .filter(|t| t.has_synced() || t.has_plain() || t.instrumental)
        .filter_map(|track| {
            let score = score_candidate(&track, query, target_dur)?;
            Some((score, track))
        })
        .max_by_key(|(score, _)| *score)
        .map(|(_, track)| track)
}

fn score_candidate(
    track: &LyricsTrack,
    query: &ParsedTrackQuery,
    target_dur: Option<f64>,
) -> Option<i32> {
    let mut score = 0;
    if track.has_synced() {
        score += 100;
    } else if track.has_plain() {
        score += 40;
    } else if track.instrumental {
        score += 10;
    }

    // Validate relevance against `track_name` and `artist_name` only (never `album_name`, so
    // mis-tagged LRCLIB entries cannot hijack an unrelated song via album full-text hits).
    let cand_track = tokenize_words(&track.track_name);
    let cand_artist = tokenize_words(&track.artist_name);
    let query_track = tokenize_words(&query.track);
    let query_artist = query
        .artist
        .as_deref()
        .map(tokenize_words)
        .unwrap_or_default();

    if !query_track.is_empty() {
        let in_track = query_track
            .iter()
            .filter(|w| cand_track.iter().any(|c| c == *w))
            .count();
        let in_either = query_track
            .iter()
            .filter(|w| cand_track.iter().any(|c| c == *w) || cand_artist.iter().any(|c| c == *w))
            .count();
        let min_required = query_track.len().div_ceil(2);
        if in_either < min_required {
            return None;
        }
        if in_track == query_track.len() {
            score += 45;
        } else if in_track >= min_required {
            score += 20;
        }
    }

    if !query_artist.is_empty() {
        let artist_matches = query_artist
            .iter()
            .filter(|w| cand_artist.iter().any(|c| c == *w) || cand_track.iter().any(|c| c == *w))
            .count();
        if artist_matches == 0 && query_track.len() <= 1 {
            return None;
        }
        if artist_matches == query_artist.len() {
            score += 35;
        } else if artist_matches > 0 {
            score += 15;
        } else {
            score -= 25;
        }
    }

    if let (Some(target), Some(actual)) = (target_dur, track.duration_secs) {
        let diff = (target - actual).abs();
        if diff > 90.0 {
            return None;
        }
        if diff <= 4.0 {
            score += 50;
        } else if diff <= 12.0 {
            score += 30;
        } else if diff <= 25.0 {
            score += 10;
        } else if diff <= 45.0 {
            score -= 15;
        } else {
            score -= 50;
        }
    }

    Some(score)
}

fn item_to_track(item: LrcLibItem) -> LyricsTrack {
    let synced = item
        .synced_lyrics
        .as_deref()
        .map(parse_lrc)
        .unwrap_or_default();
    let plain = item
        .plain_lyrics
        .as_deref()
        .map(|text| {
            text.lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();

    LyricsTrack {
        track_name: item.track_name,
        artist_name: item.artist_name,
        album_name: item.album_name.filter(|s| !s.trim().is_empty()),
        duration_secs: item.duration,
        instrumental: item.instrumental,
        synced,
        plain,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_youtube_titles_and_splits_artist_track() {
        let parsed = parse_youtube_title("Дора, ЛСП - Нет тебя (Official Video) [HD]");
        assert_eq!(parsed.artist.as_deref(), Some("Дора, ЛСП"));
        assert_eq!(parsed.track, "Нет тебя");
        assert_eq!(parsed.full_query, "Дора, ЛСП Нет тебя");

        let parsed_en = parse_youtube_title(
            "Daft Punk – Instant Crush (Official Video) ft. Julian Casablancas | Official",
        );
        assert_eq!(parsed_en.artist.as_deref(), Some("Daft Punk"));
        assert_eq!(parsed_en.track, "Instant Crush");

        let parsed_cover =
            parse_youtube_title("Linkin Park - The Emptiness Machine (MAPHRA Vocal Cover)");
        assert_eq!(parsed_cover.artist.as_deref(), Some("Linkin Park"));
        assert_eq!(parsed_cover.track, "The Emptiness Machine");
        assert_eq!(parsed_cover.full_query, "Linkin Park The Emptiness Machine");
    }

    #[test]
    fn rejects_unrelated_album_match_and_picks_real_track() {
        let query = parse_youtube_title("Linkin Park - The Emptiness Machine (MAPHRA Vocal Cover)");
        let wrong_album_hit = LrcLibItem {
            track_name: "Bring Me The Horizon - Doomed (MAPHRA Vocal Cover)".to_owned(),
            artist_name: "MAPHRA".to_owned(),
            album_name: Some("Linkin Park - The Emptiness Machine (MAPHRA Cover)".to_owned()),
            duration: Some(266.0),
            instrumental: false,
            plain_lyrics: None,
            synced_lyrics: Some("[00:13.00] Cut off my wings and come lock me up".to_owned()),
        };
        assert!(pick_best_candidate(vec![wrong_album_hit], &query, Some(192)).is_none());

        let right_hit = LrcLibItem {
            track_name: "The Emptiness Machine".to_owned(),
            artist_name: "Linkin Park".to_owned(),
            album_name: Some("From Zero".to_owned()),
            duration: Some(190.0),
            instrumental: false,
            plain_lyrics: None,
            synced_lyrics: Some("[00:05.48] Your blades are sharpened with precision".to_owned()),
        };
        let wrong_album_hit_2 = LrcLibItem {
            track_name: "Bring Me The Horizon - Doomed (MAPHRA Vocal Cover)".to_owned(),
            artist_name: "MAPHRA".to_owned(),
            album_name: Some("Linkin Park - The Emptiness Machine (MAPHRA Cover)".to_owned()),
            duration: Some(266.0),
            instrumental: false,
            plain_lyrics: None,
            synced_lyrics: Some("[00:13.00] Cut off my wings and come lock me up".to_owned()),
        };
        let picked = pick_best_candidate(vec![wrong_album_hit_2, right_hit], &query, Some(192));
        assert_eq!(
            picked.as_ref().map(|t| t.track_name.as_str()),
            Some("The Emptiness Machine")
        );
    }

    #[test]
    fn parses_standard_and_multi_timestamp_lrc() {
        let lrc = "\
[ar:Дора, ЛСП]
[ti:Нет тебя]
[00:20.88] Я бегу за тобою
[00:25.43][01:10.00] Пока ты наслаждаешься сном
[00:30.260] Забывая о боли
";
        let lines = parse_lrc(lrc);
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0].text, "Я бегу за тобою");
        assert!((lines[0].time_secs - 20.88).abs() < 0.001);
        assert_eq!(lines[1].text, "Пока ты наслаждаешься сном");
        assert!((lines[1].time_secs - 25.43).abs() < 0.001);
        assert_eq!(lines[2].text, "Забывая о боли");
        assert!((lines[2].time_secs - 30.26).abs() < 0.001);
        assert_eq!(lines[3].text, "Пока ты наслаждаешься сном");
        assert!((lines[3].time_secs - 70.0).abs() < 0.001);
    }

    #[test]
    fn active_line_tracks_playback_position() {
        let lines = vec![
            LyricLine {
                time_secs: 10.0,
                text: "First".to_owned(),
            },
            LyricLine {
                time_secs: 20.0,
                text: "Second".to_owned(),
            },
            LyricLine {
                time_secs: 30.0,
                text: "Third".to_owned(),
            },
        ];

        assert_eq!(active_line_index(&lines, 0.0), None);
        assert_eq!(active_line_index(&lines, 9.9), Some(0));
        assert_eq!(active_line_index(&lines, 15.0), Some(0));
        assert_eq!(active_line_index(&lines, 20.0), Some(1));
        assert_eq!(active_line_index(&lines, 45.0), Some(2));
    }
}
