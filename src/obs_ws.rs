//! Direct local OBS WebSocket v5 client (`ws://127.0.0.1:4455`).
//!
//! Implements the obs-websocket v5 JSON protocol (Hello -> SHA256 auth Identify -> Identified,
//! live events, scenes list, audio inputs mute/unmute, and stream status) with automatic reconnect.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;

const OP_HELLO: u64 = 0;
const OP_IDENTIFY: u64 = 1;
const OP_IDENTIFIED: u64 = 2;
const OP_EVENT: u64 = 5;
const OP_REQUEST: u64 = 6;
const OP_REQUEST_RESPONSE: u64 = 7;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObsConnectionStatus {
    Disabled,
    Connecting,
    Connected { version: String },
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObsAudioInput {
    pub name: String,
    pub muted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObsSnapshot {
    pub status: ObsConnectionStatus,
    pub scenes: Vec<String>,
    pub current_scene: Option<String>,
    pub audio_inputs: Vec<ObsAudioInput>,
    pub is_streaming: bool,
    pub is_recording: bool,
}

impl Default for ObsSnapshot {
    fn default() -> Self {
        Self {
            status: ObsConnectionStatus::Disabled,
            scenes: Vec::new(),
            current_scene: None,
            audio_inputs: Vec::new(),
            is_streaming: false,
            is_recording: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ObsConfig {
    pub enabled: bool,
    pub url: String,
    pub password: String,
}

enum ObsCmd {
    Configure(ObsConfig),
    SetScene(String),
    ToggleInputMute(String),
    Refresh,
}

/// Handle to the background OBS WebSocket v5 bridge.
#[derive(Clone)]
pub struct ObsBridgeService {
    tx: mpsc::UnboundedSender<ObsCmd>,
    snapshot_rx: watch::Receiver<ObsSnapshot>,
}

impl ObsBridgeService {
    pub fn spawn(rt: &tokio::runtime::Handle, initial: ObsConfig) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let initial_snap = ObsSnapshot {
            status: if initial.enabled {
                ObsConnectionStatus::Connecting
            } else {
                ObsConnectionStatus::Disabled
            },
            ..ObsSnapshot::default()
        };
        let (snap_tx, snapshot_rx) = watch::channel(initial_snap);
        rt.spawn(run_obs_loop(rx, snap_tx, initial));
        Self { tx, snapshot_rx }
    }

    pub fn snapshot(&self) -> ObsSnapshot {
        self.snapshot_rx.borrow().clone()
    }

    pub fn configure(&self, cfg: ObsConfig) {
        let _ = self.tx.send(ObsCmd::Configure(cfg));
    }

    pub fn set_scene(&self, scene_name: String) {
        let _ = self.tx.send(ObsCmd::SetScene(scene_name));
    }

    pub fn toggle_input_mute(&self, input_name: String) {
        let _ = self.tx.send(ObsCmd::ToggleInputMute(input_name));
    }

    pub fn refresh(&self) {
        let _ = self.tx.send(ObsCmd::Refresh);
    }
}

/// Computes the obs-websocket v5 authentication string:
/// `base64(sha256(base64(sha256(password + salt)) + challenge))`.
pub(crate) fn obs_auth_hash(password: &str, salt: &str, challenge: &str) -> String {
    let secret = BASE64.encode(Sha256::digest(format!("{password}{salt}").as_bytes()));
    BASE64.encode(Sha256::digest(format!("{secret}{challenge}").as_bytes()))
}

async fn run_obs_loop(
    mut rx: mpsc::UnboundedReceiver<ObsCmd>,
    snap_tx: watch::Sender<ObsSnapshot>,
    mut cfg: ObsConfig,
) {
    let req_counter = AtomicU64::new(1);

    loop {
        if !cfg.enabled || cfg.url.trim().is_empty() {
            snap_tx.send_replace(ObsSnapshot {
                status: ObsConnectionStatus::Disabled,
                ..ObsSnapshot::default()
            });
            let Some(cmd) = rx.recv().await else {
                return;
            };
            if let ObsCmd::Configure(next) = cmd {
                cfg = next;
            }
            continue;
        }

        snap_tx.send_modify(|s| {
            s.status = ObsConnectionStatus::Connecting;
        });

        let outcome = run_single_obs_session(&cfg, &mut rx, &snap_tx, &req_counter).await;
        match outcome {
            SessionOutcome::Reconfigure(next) => {
                cfg = next;
            }
            SessionOutcome::Shutdown => return,
            SessionOutcome::Disconnected(err) => {
                snap_tx.send_modify(|s| {
                    s.status = ObsConnectionStatus::Error(err);
                });
                // Wait 4s before reconnecting unless reconfigured immediately.
                tokio::select! {
                    () = tokio::time::sleep(Duration::from_secs(4)) => {}
                    maybe_cmd = rx.recv() => match maybe_cmd {
                        Some(ObsCmd::Configure(next)) => cfg = next,
                        Some(_) => {}
                        None => return,
                    }
                }
            }
        }
    }
}

enum SessionOutcome {
    Reconfigure(ObsConfig),
    Disconnected(String),
    Shutdown,
}

async fn run_single_obs_session(
    cfg: &ObsConfig,
    rx: &mut mpsc::UnboundedReceiver<ObsCmd>,
    snap_tx: &watch::Sender<ObsSnapshot>,
    req_counter: &AtomicU64,
) -> SessionOutcome {
    let request = match cfg.url.trim().into_client_request() {
        Ok(req) => req,
        Err(err) => return SessionOutcome::Disconnected(format!("Invalid URL: {err}")),
    };

    let (mut ws, _) = match tokio::time::timeout(
        Duration::from_secs(5),
        tokio_tungstenite::connect_async(request),
    )
    .await
    {
        Ok(Ok(pair)) => pair,
        Ok(Err(err)) => return SessionOutcome::Disconnected(format!("OBS unreachable: {err}")),
        Err(_) => return SessionOutcome::Disconnected("Connection to OBS timed out".to_owned()),
    };

    // 1. Expect Hello (op 0)
    let hello = match read_obs_json(&mut ws).await {
        Ok(Some(v)) if v["op"].as_u64() == Some(OP_HELLO) => v,
        Ok(_) => return SessionOutcome::Disconnected("Unexpected OBS Hello frame".to_owned()),
        Err(err) => return SessionOutcome::Disconnected(err),
    };
    let obs_version = hello["d"]["obsWebSocketVersion"]
        .as_str()
        .unwrap_or("5.x")
        .to_owned();

    // 2. Send Identify (op 1)
    let mut identify_data = json!({ "rpcVersion": 1 });
    if let Some(auth) = hello["d"]["authentication"].as_object() {
        let challenge = auth
            .get("challenge")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let salt = auth.get("salt").and_then(Value::as_str).unwrap_or_default();
        if !challenge.is_empty() && !salt.is_empty() {
            if cfg.password.is_empty() {
                return SessionOutcome::Disconnected(
                    "OBS requires a WebSocket password (set it in Stream & OBS)".to_owned(),
                );
            }
            identify_data["authentication"] =
                Value::String(obs_auth_hash(&cfg.password, salt, challenge));
        }
    }
    let identify_msg = json!({ "op": OP_IDENTIFY, "d": identify_data });
    if let Err(err) = ws
        .send(Message::Text(identify_msg.to_string().into()))
        .await
    {
        return SessionOutcome::Disconnected(format!("Identify failed: {err}"));
    }

    // 3. Expect Identified (op 2)
    match read_obs_json(&mut ws).await {
        Ok(Some(v)) if v["op"].as_u64() == Some(OP_IDENTIFIED) => {}
        Ok(None) => {
            return SessionOutcome::Disconnected(
                "OBS rejected authentication (check password)".to_owned(),
            );
        }
        Ok(_) => return SessionOutcome::Disconnected("Expected OBS Identified frame".to_owned()),
        Err(err) => return SessionOutcome::Disconnected(err),
    }

    snap_tx.send_modify(|s| {
        s.status = ObsConnectionStatus::Connected {
            version: obs_version.clone(),
        };
    });

    let mut pending_mute_queries: HashMap<String, String> = HashMap::new();

    // Initial state fetch: scenes, inputs, stream status.
    send_obs_request(&mut ws, req_counter, "GetSceneList", None).await;
    send_obs_request(&mut ws, req_counter, "GetInputList", None).await;
    send_obs_request(&mut ws, req_counter, "GetStreamStatus", None).await;
    send_obs_request(&mut ws, req_counter, "GetRecordStatus", None).await;

    loop {
        tokio::select! {
            maybe_cmd = rx.recv() => {
                let Some(cmd) = maybe_cmd else {
                    let _ = ws.close(None).await;
                    return SessionOutcome::Shutdown;
                };
                match cmd {
                    ObsCmd::Configure(next) => {
                        let _ = ws.close(None).await;
                        return SessionOutcome::Reconfigure(next);
                    }
                    ObsCmd::SetScene(scene_name) => {
                        send_obs_request(
                            &mut ws,
                            req_counter,
                            "SetCurrentProgramScene",
                            Some(json!({ "sceneName": scene_name })),
                        ).await;
                    }
                    ObsCmd::ToggleInputMute(input_name) => {
                        let req_id = send_obs_request(
                            &mut ws,
                            req_counter,
                            "ToggleInputMute",
                            Some(json!({ "inputName": input_name })),
                        ).await;
                        pending_mute_queries.insert(req_id, input_name);
                    }
                    ObsCmd::Refresh => {
                        send_obs_request(&mut ws, req_counter, "GetSceneList", None).await;
                        send_obs_request(&mut ws, req_counter, "GetInputList", None).await;
                        send_obs_request(&mut ws, req_counter, "GetStreamStatus", None).await;
                        send_obs_request(&mut ws, req_counter, "GetRecordStatus", None).await;
                    }
                }
            }
            maybe_msg = ws.next() => {
                match maybe_msg {
                    Some(Ok(Message::Text(text))) => {
                        if let Ok(val) = serde_json::from_str::<Value>(&text) {
                            handle_obs_frame(&val, &mut ws, req_counter, snap_tx, &mut pending_mute_queries).await;
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        let _ = ws.send(Message::Pong(payload)).await;
                    }
                    Some(Ok(Message::Close(_))) | None => {
                        return SessionOutcome::Disconnected("OBS closed connection".to_owned());
                    }
                    Some(Err(err)) => {
                        return SessionOutcome::Disconnected(format!("OBS socket error: {err}"));
                    }
                    _ => {}
                }
            }
        }
    }
}

async fn read_obs_json(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> Result<Option<Value>, String> {
    while let Some(frame) = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .map_err(|_| "OBS handshake timed out".to_owned())?
    {
        match frame.map_err(|e| format!("OBS read error: {e}"))? {
            Message::Text(text) => {
                let parsed: Value =
                    serde_json::from_str(&text).map_err(|e| format!("Invalid OBS JSON: {e}"))?;
                return Ok(Some(parsed));
            }
            Message::Close(_) => return Ok(None),
            Message::Ping(payload) => {
                let _ = ws.send(Message::Pong(payload)).await;
            }
            _ => {}
        }
    }
    Ok(None)
}

async fn send_obs_request(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    counter: &AtomicU64,
    request_type: &str,
    request_data: Option<Value>,
) -> String {
    let id = format!("twir-{}", counter.fetch_add(1, Ordering::Relaxed));
    let mut d = json!({
        "requestType": request_type,
        "requestId": id,
    });
    if let Some(data) = request_data {
        d["requestData"] = data;
    }
    let payload = json!({ "op": OP_REQUEST, "d": d });
    let _ = ws.send(Message::Text(payload.to_string().into())).await;
    id
}

async fn handle_obs_frame(
    val: &Value,
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    counter: &AtomicU64,
    snap_tx: &watch::Sender<ObsSnapshot>,
    pending_mute_queries: &mut HashMap<String, String>,
) {
    match val["op"].as_u64() {
        Some(OP_REQUEST_RESPONSE) => {
            let d = &val["d"];
            if d["requestStatus"]["result"].as_bool() != Some(true) {
                return;
            }
            let req_type = d["requestType"].as_str().unwrap_or_default();
            let resp = &d["responseData"];
            match req_type {
                "GetSceneList" => {
                    let current = resp["currentProgramSceneName"]
                        .as_str()
                        .map(ToOwned::to_owned);
                    let mut scenes: Vec<String> = resp["scenes"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|s| s["sceneName"].as_str().map(ToOwned::to_owned))
                        .collect();
                    // OBS returns scenes bottom-to-top; reverse for natural top-to-bottom UI order.
                    scenes.reverse();
                    snap_tx.send_modify(|s| {
                        s.scenes = scenes;
                        s.current_scene = current;
                    });
                }
                "GetInputList" => {
                    let inputs: Vec<String> = resp["inputs"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|inp| {
                            let kind = inp["inputKind"].as_str().unwrap_or_default();
                            // Filter to audio/capture/media inputs for quick mute controls.
                            let is_audio = kind.contains("audio")
                                || kind.contains("wasapi")
                                || kind.contains("pulse")
                                || kind.contains("alsa")
                                || kind.contains("coreaudio")
                                || kind.contains("jack")
                                || kind.contains("pipewire");
                            if is_audio {
                                inp["inputName"].as_str().map(ToOwned::to_owned)
                            } else {
                                None
                            }
                        })
                        .take(16)
                        .collect();
                    snap_tx.send_modify(|s| {
                        s.audio_inputs = inputs
                            .iter()
                            .map(|name| ObsAudioInput {
                                name: name.clone(),
                                muted: false,
                            })
                            .collect();
                    });
                    for name in inputs {
                        let req_id = send_obs_request(
                            ws,
                            counter,
                            "GetInputMute",
                            Some(json!({ "inputName": name })),
                        )
                        .await;
                        pending_mute_queries.insert(req_id, name);
                    }
                }
                "GetInputMute" | "ToggleInputMute" => {
                    let req_id = d["requestId"].as_str().unwrap_or_default();
                    let name = pending_mute_queries
                        .remove(req_id)
                        .or_else(|| resp["inputName"].as_str().map(ToOwned::to_owned));
                    if let (Some(name), Some(muted)) = (name, resp["inputMuted"].as_bool()) {
                        snap_tx.send_modify(|s| {
                            if let Some(inp) = s.audio_inputs.iter_mut().find(|i| i.name == name) {
                                inp.muted = muted;
                            }
                        });
                    }
                }
                "GetStreamStatus" => {
                    if let Some(active) = resp["outputActive"].as_bool() {
                        snap_tx.send_modify(|s| s.is_streaming = active);
                    }
                }
                "GetRecordStatus" => {
                    if let Some(active) = resp["outputActive"].as_bool() {
                        snap_tx.send_modify(|s| s.is_recording = active);
                    }
                }
                _ => {}
            }
        }
        Some(OP_EVENT) => {
            let d = &val["d"];
            let event_type = d["eventType"].as_str().unwrap_or_default();
            let data = &d["eventData"];
            match event_type {
                "CurrentProgramSceneChanged" => {
                    if let Some(name) = data["sceneName"].as_str() {
                        snap_tx.send_modify(|s| s.current_scene = Some(name.to_owned()));
                    }
                }
                "SceneListChanged" => {
                    send_obs_request(ws, counter, "GetSceneList", None).await;
                }
                "InputMuteStateChanged" => {
                    if let (Some(name), Some(muted)) =
                        (data["inputName"].as_str(), data["inputMuted"].as_bool())
                    {
                        snap_tx.send_modify(|s| {
                            if let Some(inp) = s.audio_inputs.iter_mut().find(|i| i.name == name) {
                                inp.muted = muted;
                            } else {
                                s.audio_inputs.push(ObsAudioInput {
                                    name: name.to_owned(),
                                    muted,
                                });
                            }
                        });
                    }
                }
                "StreamStateChanged" => {
                    if let Some(active) = data["outputActive"].as_bool() {
                        snap_tx.send_modify(|s| s.is_streaming = active);
                    }
                }
                "RecordStateChanged" => {
                    if let Some(active) = data["outputActive"].as_bool() {
                        snap_tx.send_modify(|s| s.is_recording = active);
                    }
                }
                _ => {}
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn obs_v5_auth_hash_matches_spec_vector() {
        // Official obs-websocket v5 protocol example vector.
        let hash = obs_auth_hash(
            "supersecretpassword",
            "lM1GncleQOaCu9lT1yeUZhFYnqhsLLP1G5lAGo3ixaI=",
            "+IxH4CnCiqpX1rM9scsNynZzbOe4KhDeYcTNS3PDaeY=",
        );
        assert_eq!(hash, "1Ct943GAT+6YQUUX47Ia/ncufilbe6+oD6lY+5kaCu4=");
    }

    #[tokio::test]
    async fn obs_bridge_authenticates_loads_scenes_and_toggles_mute() -> anyhow::Result<()> {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        let salt = "test-salt-123";
        let challenge = "test-challenge-456";
        let password = "secret";
        let expected_auth = obs_auth_hash(password, salt, challenge);

        let server = tokio::spawn(async move {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
                return;
            };
            let hello = json!({
                "op": OP_HELLO,
                "d": {
                    "obsWebSocketVersion": "5.5.4",
                    "rpcVersion": 1,
                    "authentication": { "challenge": challenge, "salt": salt }
                }
            });
            let _ = ws.send(Message::Text(hello.to_string().into())).await;

            // Expect Identify with matching SHA256 auth
            let Some(Ok(Message::Text(identify_raw))) = ws.next().await else {
                return;
            };
            let Ok(identify) = serde_json::from_str::<Value>(&identify_raw) else {
                return;
            };
            if identify["d"]["authentication"].as_str() != Some(expected_auth.as_str()) {
                let _ = ws.close(None).await;
                return;
            }
            let identified = json!({ "op": OP_IDENTIFIED, "d": { "negotiatedRpcVersion": 1 } });
            let _ = ws.send(Message::Text(identified.to_string().into())).await;

            let mut mic_muted = true;
            while let Some(Ok(Message::Text(raw))) = ws.next().await {
                let Ok(msg) = serde_json::from_str::<Value>(&raw) else {
                    continue;
                };
                if msg["op"].as_u64() != Some(OP_REQUEST) {
                    continue;
                }
                let req_id = msg["d"]["requestId"].as_str().unwrap_or_default();
                let req_type = msg["d"]["requestType"].as_str().unwrap_or_default();
                let req_data = &msg["d"]["requestData"];
                let resp_data = match req_type {
                    "GetSceneList" => json!({
                        "currentProgramSceneName": "Gaming",
                        "scenes": [
                            { "sceneName": "BRB" },
                            { "sceneName": "Gaming" },
                            { "sceneName": "Just Chatting" }
                        ]
                    }),
                    "GetInputList" => json!({
                        "inputs": [
                            { "inputName": "Mic/Aux", "inputKind": "pulse_input_capture" },
                            { "inputName": "Desktop Audio", "inputKind": "pulse_output_capture" },
                            { "inputName": "Webcam", "inputKind": "v4l2_input" }
                        ]
                    }),
                    "GetInputMute" => {
                        let muted = req_data["inputName"].as_str() == Some("Mic/Aux") && mic_muted;
                        json!({ "inputMuted": muted })
                    }
                    "ToggleInputMute" => {
                        mic_muted = !mic_muted;
                        json!({ "inputMuted": mic_muted })
                    }
                    "SetCurrentProgramScene" => {
                        let scene = req_data["sceneName"].as_str().unwrap_or("Gaming");
                        let ev = json!({
                            "op": OP_EVENT,
                            "d": {
                                "eventType": "CurrentProgramSceneChanged",
                                "eventData": { "sceneName": scene }
                            }
                        });
                        let _ = ws.send(Message::Text(ev.to_string().into())).await;
                        json!({})
                    }
                    "GetStreamStatus" => json!({ "outputActive": true }),
                    "GetRecordStatus" => json!({ "outputActive": false }),
                    _ => json!({}),
                };
                let resp = json!({
                    "op": OP_REQUEST_RESPONSE,
                    "d": {
                        "requestType": req_type,
                        "requestId": req_id,
                        "requestStatus": { "result": true, "code": 100 },
                        "responseData": resp_data
                    }
                });
                let _ = ws.send(Message::Text(resp.to_string().into())).await;
            }
        });

        let bridge = ObsBridgeService::spawn(
            &tokio::runtime::Handle::current(),
            ObsConfig {
                enabled: true,
                url: format!("ws://127.0.0.1:{port}"),
                password: password.to_owned(),
            },
        );

        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            let snap = bridge.snapshot();
            if matches!(snap.status, ObsConnectionStatus::Connected { ref version } if version == "5.5.4")
                && snap.scenes.len() == 3
                && snap
                    .audio_inputs
                    .iter()
                    .any(|i| i.name == "Mic/Aux" && i.muted)
            {
                assert_eq!(snap.scenes, vec!["Just Chatting", "Gaming", "BRB"]);
                assert_eq!(snap.current_scene.as_deref(), Some("Gaming"));
                assert!(snap.is_streaming);
                assert!(!snap.is_recording);
                assert_eq!(snap.audio_inputs.len(), 2);
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for OBS sync: {snap:?}"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }

        bridge.set_scene("BRB".to_owned());
        bridge.toggle_input_mute("Mic/Aux".to_owned());

        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            let snap = bridge.snapshot();
            if snap.current_scene.as_deref() == Some("BRB")
                && snap
                    .audio_inputs
                    .iter()
                    .any(|i| i.name == "Mic/Aux" && !i.muted)
            {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for OBS mutations: {snap:?}"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }

        drop(bridge);
        let _ = server.await;
        Ok(())
    }
}
