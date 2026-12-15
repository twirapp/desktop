//! Embedded QuickJS solver for YouTube `sig` and `n` stream URL challenges using the official
//! `yt-dlp/ejs` bundle (Unlicense).
//!
//! - Preprocesses YouTube's `base.js` player once per player version and caches the compact
//!   preprocessed solver script (~15 KB) + `signatureTimestamp` on disk.
//! - Spawns a dedicated QuickJS worker thread on demand and tears it down automatically after
//!   20 seconds of inactivity so QuickJS's memory is returned to the OS while idle.
//! - 100% safe Rust (zero `unsafe`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, mpsc as std_mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use rquickjs::{Context, Runtime};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex as AsyncMutex, oneshot};

const EJS_LIB: &str = include_str!("../assets/ejs/yt.solver.lib.min.js");
const EJS_CORE: &str = include_str!("../assets/ejs/yt.solver.core.min.js");

/// Tear down the QuickJS worker thread after this long without a solve request.
const WORKER_IDLE_TIMEOUT: Duration = Duration::from_secs(20);
/// Refresh the discovered YouTube player version after an hour.
const PLAYER_CACHE_TTL: Duration = Duration::from_secs(3600);
/// Reference embed URL used only to discover the current player `jsUrl`.
const PLAYER_DISCOVERY_EMBED_URL: &str = "https://www.youtube.com/embed/dQw4w9WgXcQ";
const WEB_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
    (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreparedPlayer {
    pub player_id: String,
    pub sts: u32,
    pub preprocessed_player: String,
}

#[derive(Debug, Clone, Default)]
pub struct SolvedChallenges {
    pub n: HashMap<String, String>,
    pub sig: HashMap<String, String>,
}

struct CachedPlayer {
    player: PreparedPlayer,
    fetched_at: Instant,
}

enum WorkerJob {
    Preprocess {
        raw_js: String,
        reply: oneshot::Sender<Result<String>>,
    },
    Solve {
        preprocessed_player: String,
        n_challenges: Vec<String>,
        sig_challenges: Vec<String>,
        reply: oneshot::Sender<Result<SolvedChallenges>>,
    },
}

/// Shared, lazily-initialized QuickJS EJS solver.
pub struct EjsSolver {
    cache_dir: PathBuf,
    http: reqwest::Client,
    player_cache: AsyncMutex<Option<CachedPlayer>>,
    worker_tx: StdMutex<Option<std_mpsc::Sender<WorkerJob>>>,
}

impl EjsSolver {
    pub fn new(cache_dir: PathBuf, http: reqwest::Client) -> Arc<Self> {
        Arc::new(Self {
            cache_dir: cache_dir.join("ejs"),
            http,
            player_cache: AsyncMutex::new(None),
            worker_tx: StdMutex::new(None),
        })
    }

    /// Returns the current YouTube player `signatureTimestamp` and preprocessed EJS script,
    /// using an in-memory and on-disk cache keyed by YouTube player revision ID.
    pub async fn prepared_player(&self) -> Result<PreparedPlayer> {
        {
            let guard = self.player_cache.lock().await;
            if let Some(cached) = guard.as_ref()
                && cached.fetched_at.elapsed() < PLAYER_CACHE_TTL
            {
                return Ok(cached.player.clone());
            }
        }

        let (player_id, discovered_js_url) = self.discover_player_js_url().await?;
        let tcl_url = format!(
            "https://www.youtube.com/s/player/{player_id}/player_ias_tcl.vflset/en_US/base.js"
        );
        let cache_key = format!("{player_id}-ias-tcl");
        let disk_path = self.cache_dir.join(format!("{cache_key}.json"));
        if let Ok(raw) = std::fs::read_to_string(&disk_path)
            && let Ok(cached) = serde_json::from_str::<PreparedPlayer>(&raw)
            && cached.player_id == cache_key
            && !cached.preprocessed_player.is_empty()
        {
            let mut guard = self.player_cache.lock().await;
            *guard = Some(CachedPlayer {
                player: cached.clone(),
                fetched_at: Instant::now(),
            });
            return Ok(cached);
        }

        tracing::info!(player_id = %player_id, "downloading and preprocessing YouTube player JS (ias_tcl)");
        let raw_js = match self
            .http
            .get(&tcl_url)
            .header("User-Agent", WEB_UA)
            .timeout(Duration::from_secs(20))
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
        {
            Ok(resp) => resp
                .text()
                .await
                .context("read YouTube player_ias_tcl base.js body")?,
            Err(_) => self
                .http
                .get(&discovered_js_url)
                .header("User-Agent", WEB_UA)
                .timeout(Duration::from_secs(20))
                .send()
                .await
                .context("download YouTube base.js")?
                .error_for_status()
                .context("YouTube base.js HTTP error")?
                .text()
                .await
                .context("read YouTube base.js body")?,
        };

        let sts = extract_signature_timestamp(&raw_js)
            .context("could not find signatureTimestamp in YouTube player JS")?;

        let preprocessed_player = self.preprocess_player_js(raw_js).await?;
        let prepared = PreparedPlayer {
            player_id: cache_key.clone(),
            sts,
            preprocessed_player,
        };

        let _ = std::fs::create_dir_all(&self.cache_dir);
        if let Ok(json) = serde_json::to_string(&prepared) {
            let _ = std::fs::write(&disk_path, json);
            prune_old_player_caches(&self.cache_dir, &cache_key);
        }

        let mut guard = self.player_cache.lock().await;
        *guard = Some(CachedPlayer {
            player: prepared.clone(),
            fetched_at: Instant::now(),
        });
        Ok(prepared)
    }

    /// Solves `n` throttling and `sig` signature challenges for one or more stream URLs.
    pub async fn solve(
        &self,
        player: &PreparedPlayer,
        n_challenges: Vec<String>,
        sig_challenges: Vec<String>,
    ) -> Result<SolvedChallenges> {
        if n_challenges.is_empty() && sig_challenges.is_empty() {
            return Ok(SolvedChallenges::default());
        }
        let (reply_tx, reply_rx) = oneshot::channel();
        self.send_job(WorkerJob::Solve {
            preprocessed_player: player.preprocessed_player.clone(),
            n_challenges,
            sig_challenges,
            reply: reply_tx,
        })?;
        reply_rx.await.context("EJS worker dropped reply")?
    }

    async fn preprocess_player_js(&self, raw_js: String) -> Result<String> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.send_job(WorkerJob::Preprocess {
            raw_js,
            reply: reply_tx,
        })?;
        reply_rx.await.context("EJS worker dropped reply")?
    }

    async fn discover_player_js_url(&self) -> Result<(String, String)> {
        let html = self
            .http
            .get(PLAYER_DISCOVERY_EMBED_URL)
            .header("User-Agent", WEB_UA)
            .header("Cookie", "SOCS=CAISAiAD")
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .context("fetch YouTube embed page for player version")?
            .error_for_status()
            .context("YouTube embed page HTTP error")?
            .text()
            .await
            .context("read YouTube embed page")?;

        extract_player_js_url(&html).context("could not find player jsUrl in YouTube embed HTML")
    }
}

impl EjsSolver {
    fn send_job(&self, mut job: WorkerJob) -> Result<()> {
        let mut guard = self
            .worker_tx
            .lock()
            .map_err(|_| anyhow::anyhow!("EJS worker lock poisoned"))?;
        if let Some(tx) = guard.as_ref() {
            match tx.send(job) {
                Ok(()) => return Ok(()),
                Err(std_mpsc::SendError(returned)) => {
                    job = returned;
                }
            }
        }
        let (tx, rx) = std_mpsc::channel();
        std::thread::Builder::new()
            .name("twir-ejs-qjs".to_owned())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || run_qjs_worker(rx))
            .context("spawn QuickJS EJS worker thread")?;
        tx.send(job)
            .map_err(|_| anyhow::anyhow!("new QuickJS EJS worker exited immediately"))?;
        *guard = Some(tx);
        Ok(())
    }
}

const EJS_SHIM: &str = r#"
(() => {
    const mods = (typeof lib === 'object' && lib !== null)
        ? (lib.lib || lib.default || lib)
        : {};
    globalThis.require = function(name) {
        if (Object.prototype.hasOwnProperty.call(mods, name)) {
            return mods[name];
        }
        throw new Error('Unsupported EJS module: ' + name);
    };
    if (typeof globalThis.structuredClone !== 'function') {
        const clone = (v) => {
            if (v === null || typeof v !== 'object') return v;
            if (v instanceof RegExp) return new RegExp(v.source, v.flags);
            if (Array.isArray(v)) return v.map(clone);
            const out = {};
            for (const k of Object.keys(v)) {
                out[k] = clone(v[k]);
            }
            return out;
        };
        globalThis.structuredClone = clone;
    }
})();
"#;

fn init_ejs_context(ctx: &Context) -> Result<()> {
    ctx.with(|ctx| -> Result<()> {
        let eval_checked = |label: &str, code: &str| -> Result<()> {
            if let Err(err) = ctx.eval::<(), _>(code) {
                let detail = ctx
                    .catch()
                    .into_exception()
                    .and_then(|ex| ex.message())
                    .unwrap_or_else(|| err.to_string());
                bail!("{label}: {detail}");
            }
            Ok(())
        };
        eval_checked("eval yt.solver.lib.min.js", EJS_LIB)?;
        eval_checked("install EJS require shim", EJS_SHIM)?;
        eval_checked("eval yt.solver.core.min.js", EJS_CORE)?;
        Ok(())
    })
}

fn run_qjs_worker(rx: std_mpsc::Receiver<WorkerJob>) {
    let Ok(rt) = Runtime::new() else {
        tracing::error!("failed to create QuickJS runtime");
        return;
    };
    // Cap QuickJS heap to 384 MB (parsing YouTube's ~4 MB base.js AST during one-time
    // preprocessing peaks around ~180 MB before the worker exits on idle).
    rt.set_memory_limit(384 * 1024 * 1024);
    let Ok(ctx) = Context::full(&rt) else {
        tracing::error!("failed to create QuickJS context");
        return;
    };

    if let Err(err) = init_ejs_context(&ctx) {
        tracing::error!(error = %err, "failed to initialize QuickJS EJS solver");
        return;
    }

    tracing::debug!("QuickJS EJS worker started");
    loop {
        match rx.recv_timeout(WORKER_IDLE_TIMEOUT) {
            Ok(WorkerJob::Preprocess { raw_js, reply }) => {
                let res = eval_preprocess(&ctx, &raw_js);
                let _ = reply.send(res);
            }
            Ok(WorkerJob::Solve {
                preprocessed_player,
                n_challenges,
                sig_challenges,
                reply,
            }) => {
                let res = eval_solve(&ctx, &preprocessed_player, &n_challenges, &sig_challenges);
                let _ = reply.send(res);
            }
            Err(std_mpsc::RecvTimeoutError::Timeout)
            | Err(std_mpsc::RecvTimeoutError::Disconnected) => {
                tracing::debug!("QuickJS EJS worker shutting down after idle");
                break;
            }
        }
    }
}

#[derive(Deserialize)]
struct EjsOutput {
    #[serde(rename = "type")]
    kind: String,
    preprocessed_player: Option<String>,
    #[serde(default)]
    responses: Vec<EjsResponseItem>,
    error: Option<String>,
}

#[derive(Deserialize)]
struct EjsResponseItem {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    data: HashMap<String, String>,
    error: Option<String>,
}

fn call_jsc(ctx: &Context, input_json: &str) -> Result<EjsOutput> {
    let raw_out: String = ctx.with(|ctx| -> Result<String> {
        let globals = ctx.globals();
        globals
            .set("__twir_ejs_in", input_json)
            .map_err(|e| anyhow::anyhow!("set EJS input global: {e}"))?;
        let out: String = match ctx.eval(
            r#"(() => {
                const fn = (typeof jsc === 'function') ? jsc : (jsc && jsc.default);
                if (typeof fn !== 'function') {
                    return JSON.stringify({ type: 'error', error: 'jsc solver entry not found' });
                }
                const input = JSON.parse(globalThis.__twir_ejs_in);
                delete globalThis.__twir_ejs_in;
                return JSON.stringify(fn(input));
            })()"#,
        ) {
            Ok(v) => v,
            Err(err) => {
                let detail = ctx
                    .catch()
                    .into_exception()
                    .map(|ex| {
                        format!(
                            "{} {}",
                            ex.message().unwrap_or_default(),
                            ex.stack().unwrap_or_default()
                        )
                    })
                    .unwrap_or_else(|| err.to_string());
                bail!("QuickJS eval error: {detail}");
            }
        };
        Ok(out)
    })?;

    let parsed: EjsOutput =
        serde_json::from_str(&raw_out).context("parse QuickJS EJS JSON output")?;
    if parsed.kind != "result" {
        bail!(
            "EJS solver failed: {}",
            parsed.error.as_deref().unwrap_or("unknown error")
        );
    }
    Ok(parsed)
}

fn eval_preprocess(ctx: &Context, raw_js: &str) -> Result<String> {
    let input = serde_json::json!({
        "type": "player",
        "player": raw_js,
        "requests": [],
        "output_preprocessed": true,
    });
    let output = call_jsc(ctx, &input.to_string())?;
    output
        .preprocessed_player
        .filter(|s| !s.is_empty())
        .context("EJS did not return preprocessed_player")
}

fn eval_solve(
    ctx: &Context,
    preprocessed_player: &str,
    n_challenges: &[String],
    sig_challenges: &[String],
) -> Result<SolvedChallenges> {
    let mut requests = Vec::new();
    let mut order = Vec::new();
    if !n_challenges.is_empty() {
        requests.push(serde_json::json!({
            "type": "n",
            "challenges": n_challenges,
        }));
        order.push("n");
    }
    if !sig_challenges.is_empty() {
        requests.push(serde_json::json!({
            "type": "sig",
            "challenges": sig_challenges,
        }));
        order.push("sig");
    }
    let input = serde_json::json!({
        "type": "preprocessed",
        "preprocessed_player": preprocessed_player,
        "requests": requests,
    });
    let output = call_jsc(ctx, &input.to_string())?;

    let mut solved = SolvedChallenges::default();
    for (kind, resp) in order.into_iter().zip(output.responses) {
        if resp.kind != "result" {
            bail!(
                "EJS {kind} challenge failed: {}",
                resp.error.as_deref().unwrap_or("unknown error")
            );
        }
        match kind {
            "n" => solved.n = resp.data,
            "sig" => solved.sig = resp.data,
            _ => {}
        }
    }
    Ok(solved)
}

pub(crate) fn extract_player_js_url(html: &str) -> Option<(String, String)> {
    let marker = "\"jsUrl\":\"";
    let start = html.find(marker)? + marker.len();
    let rest = &html[start..];
    let end = rest.find('"')?;
    let js_path = rest[..end].replace("\\/", "/");
    let player_marker = "/s/player/";
    let id_start = js_path.find(player_marker)? + player_marker.len();
    let id_rest = &js_path[id_start..];
    let id_end = id_rest.find('/')?;
    let player_id = id_rest[..id_end].to_owned();
    let full_url = if js_path.starts_with("http") {
        js_path
    } else {
        format!("https://www.youtube.com{js_path}")
    };
    Some((player_id, full_url))
}

pub(crate) fn extract_signature_timestamp(js: &str) -> Option<u32> {
    let marker = "signatureTimestamp:";
    let idx = js.find(marker)? + marker.len();
    let digits: String = js[idx..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

fn prune_old_player_caches(dir: &Path, keep_player_id: &str) {
    let keep_name = format!("{keep_player_id}.json");
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_name().to_str() != Some(keep_name.as_str()) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_player_js_url_and_sts() {
        let html = r#"{"jsUrl":"\/s\/player\/b6fad11a\/player_ias.vflset\/en_US\/base.js"}"#;
        let parsed = extract_player_js_url(html);
        assert_eq!(
            parsed,
            Some((
                "b6fad11a".to_owned(),
                "https://www.youtube.com/s/player/b6fad11a/player_ias.vflset/en_US/base.js"
                    .to_owned()
            ))
        );
        assert_eq!(
            extract_signature_timestamp("foo={signatureTimestamp:20795001,bar:1}"),
            Some(20_795_001)
        );
    }

    #[test]
    fn quickjs_loads_embedded_ejs_bundle_cleanly() -> Result<()> {
        let rt = Runtime::new()?;
        let ctx = Context::full(&rt)?;
        init_ejs_context(&ctx)?;
        ctx.with(|ctx| -> Result<()> {
            let is_fn: bool = ctx
                .eval("typeof jsc === 'function' || typeof (jsc && jsc.default) === 'function'")?;
            assert!(is_fn, "expected jsc entrypoint from yt.solver.core.min.js");
            Ok(())
        })
    }
}
