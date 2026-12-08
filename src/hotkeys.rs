//! Cross-platform global hotkeys for Song Requests control.
//!
//! Uses `global-hotkey` (Win32 `RegisterHotKey` on Windows, Carbon/`CGEventTap` on macOS,
//! X11 `XGrabKey` on Linux/BSD). [`HotkeyService`] is owned by the GPUI main UI thread so
//! Windows and macOS message/run loops deliver events without thread-affinity violations.

use std::collections::HashMap;
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use global_hotkey::hotkey::{CMD_OR_CTRL, Code, HotKey, Modifiers};
use global_hotkey::{
    Error as GlobalHotkeyError, GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::mpsc;

const EVENT_POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Actions controllable via global desktop shortcuts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotkeyAction {
    /// Play or pause the active Song Requests track.
    PlayPause,
    /// Skip the current Song Requests track.
    Skip,
    /// Increase Song Requests volume by 5%.
    VolumeUp,
    /// Decrease Song Requests volume by 5%.
    VolumeDown,
    /// Toggle mute while remembering the previous non-zero volume.
    MuteToggle,
    /// Toggle accepting Song Requests on or off.
    ToggleRequests,
    /// Start the Be Right Back overlay timer with the configured default duration.
    BrbStart,
    /// Stop the Be Right Back overlay timer.
    BrbStop,
    /// Apply the "Game" Song Requests volume preset.
    VolumePresetGame,
    /// Apply the "Just Chatting" Song Requests volume preset.
    VolumePresetChat,
    /// Show or hide the always-on-top Mini-Player window.
    ToggleMiniPlayer,
}

impl HotkeyAction {
    /// All supported hotkey actions in display order.
    pub const ALL: [Self; 11] = [
        Self::PlayPause,
        Self::Skip,
        Self::VolumeUp,
        Self::VolumeDown,
        Self::MuteToggle,
        Self::ToggleRequests,
        Self::BrbStart,
        Self::BrbStop,
        Self::VolumePresetGame,
        Self::VolumePresetChat,
        Self::ToggleMiniPlayer,
    ];

    /// Zero-based index matching [`Self::ALL`].
    pub const fn index(self) -> usize {
        match self {
            Self::PlayPause => 0,
            Self::Skip => 1,
            Self::VolumeUp => 2,
            Self::VolumeDown => 3,
            Self::MuteToggle => 4,
            Self::ToggleRequests => 5,
            Self::BrbStart => 6,
            Self::BrbStop => 7,
            Self::VolumePresetGame => 8,
            Self::VolumePresetChat => 9,
            Self::ToggleMiniPlayer => 10,
        }
    }

    /// Stable identifier for UI element IDs and logs.
    pub const fn id(self) -> &'static str {
        match self {
            Self::PlayPause => "play_pause",
            Self::Skip => "skip",
            Self::VolumeUp => "volume_up",
            Self::VolumeDown => "volume_down",
            Self::MuteToggle => "mute_toggle",
            Self::ToggleRequests => "toggle_requests",
            Self::BrbStart => "brb_start",
            Self::BrbStop => "brb_stop",
            Self::VolumePresetGame => "volume_preset_game",
            Self::VolumePresetChat => "volume_preset_chat",
            Self::ToggleMiniPlayer => "toggle_mini_player",
        }
    }

    /// Human-readable title displayed in the Hotkeys settings view.
    pub const fn label(self) -> &'static str {
        match self {
            Self::PlayPause => "Play / Pause",
            Self::Skip => "Skip Track",
            Self::VolumeUp => "Volume Up (+5%)",
            Self::VolumeDown => "Volume Down (-5%)",
            Self::MuteToggle => "Mute / Unmute",
            Self::ToggleRequests => "Toggle Song Requests",
            Self::BrbStart => "Start BRB Timer",
            Self::BrbStop => "Stop BRB Timer",
            Self::VolumePresetGame => "Volume Preset: Game",
            Self::VolumePresetChat => "Volume Preset: Chat",
            Self::ToggleMiniPlayer => "Toggle Mini-Player",
        }
    }

    /// Short description of what the shortcut triggers.
    pub const fn description(self) -> &'static str {
        match self {
            Self::PlayPause => "Toggle playback of the current or next queued song request.",
            Self::Skip => "Skip the currently playing song request.",
            Self::VolumeUp => "Increase player and Twir Song Requests volume by 5%.",
            Self::VolumeDown => "Decrease player and Twir Song Requests volume by 5%.",
            Self::MuteToggle => "Mute audio or restore the previous non-zero volume.",
            Self::ToggleRequests => "Turn accepting viewer song requests on or off.",
            Self::BrbStart => "Start your Twir Be Right Back overlay countdown.",
            Self::BrbStop => "Stop the active Twir Be Right Back overlay countdown.",
            Self::VolumePresetGame => "Jump Song Requests volume to your Game preset.",
            Self::VolumePresetChat => "Jump Song Requests volume to your Just Chatting preset.",
            Self::ToggleMiniPlayer => "Open or close the floating always-on-top Mini-Player.",
        }
    }

    /// Default human-readable accelerator string for this action.
    pub const fn default_binding(self) -> &'static str {
        match self {
            Self::PlayPause => "Ctrl+Shift+Space",
            Self::Skip => "Ctrl+Shift+Right",
            Self::VolumeUp => "Ctrl+Shift+Up",
            Self::VolumeDown => "Ctrl+Shift+Down",
            Self::MuteToggle => "Ctrl+Shift+M",
            Self::ToggleRequests => "Ctrl+Shift+R",
            Self::BrbStart
            | Self::BrbStop
            | Self::VolumePresetGame
            | Self::VolumePresetChat
            | Self::ToggleMiniPlayer => "",
        }
    }

    /// Input placeholder showing example syntax for this action.
    pub const fn placeholder(self) -> &'static str {
        match self {
            Self::PlayPause => "e.g. Ctrl+Shift+Space or MediaPlayPause",
            Self::Skip => "e.g. Ctrl+Shift+Right or MediaTrackNext",
            Self::VolumeUp => "e.g. Ctrl+Shift+Up",
            Self::VolumeDown => "e.g. Ctrl+Shift+Down",
            Self::MuteToggle => "e.g. Ctrl+Shift+M",
            Self::ToggleRequests => "e.g. Ctrl+Shift+R",
            Self::BrbStart => "e.g. Ctrl+Shift+B",
            Self::BrbStop => "e.g. Ctrl+Alt+B",
            Self::VolumePresetGame => "e.g. Ctrl+Shift+1",
            Self::VolumePresetChat => "e.g. Ctrl+Shift+2",
            Self::ToggleMiniPlayer => "e.g. Ctrl+Shift+P",
        }
    }
}

/// Persisted global hotkey settings stored in [`crate::config::AppConfig`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HotkeyConfig {
    /// Master toggle for registering system-wide hotkeys.
    pub enabled: bool,
    pub play_pause: String,
    pub skip: String,
    pub volume_up: String,
    pub volume_down: String,
    pub mute_toggle: String,
    pub toggle_requests: String,
    pub brb_start: String,
    pub brb_stop: String,
    pub volume_preset_game: String,
    pub volume_preset_chat: String,
    pub toggle_mini_player: String,
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            play_pause: HotkeyAction::PlayPause.default_binding().to_owned(),
            skip: HotkeyAction::Skip.default_binding().to_owned(),
            volume_up: HotkeyAction::VolumeUp.default_binding().to_owned(),
            volume_down: HotkeyAction::VolumeDown.default_binding().to_owned(),
            mute_toggle: HotkeyAction::MuteToggle.default_binding().to_owned(),
            toggle_requests: HotkeyAction::ToggleRequests.default_binding().to_owned(),
            brb_start: String::new(),
            brb_stop: String::new(),
            volume_preset_game: String::new(),
            volume_preset_chat: String::new(),
            toggle_mini_player: String::new(),
        }
    }
}

impl HotkeyConfig {
    /// Returns the configured accelerator string for `action`.
    pub fn binding(&self, action: HotkeyAction) -> &str {
        match action {
            HotkeyAction::PlayPause => &self.play_pause,
            HotkeyAction::Skip => &self.skip,
            HotkeyAction::VolumeUp => &self.volume_up,
            HotkeyAction::VolumeDown => &self.volume_down,
            HotkeyAction::MuteToggle => &self.mute_toggle,
            HotkeyAction::ToggleRequests => &self.toggle_requests,
            HotkeyAction::BrbStart => &self.brb_start,
            HotkeyAction::BrbStop => &self.brb_stop,
            HotkeyAction::VolumePresetGame => &self.volume_preset_game,
            HotkeyAction::VolumePresetChat => &self.volume_preset_chat,
            HotkeyAction::ToggleMiniPlayer => &self.toggle_mini_player,
        }
    }

    /// Updates the configured accelerator string for `action`.
    pub fn set_binding(&mut self, action: HotkeyAction, value: String) {
        let trimmed = value.trim().to_owned();
        match action {
            HotkeyAction::PlayPause => self.play_pause = trimmed,
            HotkeyAction::Skip => self.skip = trimmed,
            HotkeyAction::VolumeUp => self.volume_up = trimmed,
            HotkeyAction::VolumeDown => self.volume_down = trimmed,
            HotkeyAction::MuteToggle => self.mute_toggle = trimmed,
            HotkeyAction::ToggleRequests => self.toggle_requests = trimmed,
            HotkeyAction::BrbStart => self.brb_start = trimmed,
            HotkeyAction::BrbStop => self.brb_stop = trimmed,
            HotkeyAction::VolumePresetGame => self.volume_preset_game = trimmed,
            HotkeyAction::VolumePresetChat => self.volume_preset_chat = trimmed,
            HotkeyAction::ToggleMiniPlayer => self.toggle_mini_player = trimmed,
        }
    }
}

/// Live registration state of the global hotkey subsystem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotkeysStatus {
    /// Disabled by the user in settings.
    Disabled,
    /// Global hotkey backend is active with the given number of bound shortcuts.
    Active(usize),
    /// Global hotkeys are unavailable on this environment/session.
    Unavailable(String),
}

impl HotkeysStatus {
    /// Human-readable status string shown in the Hotkeys view.
    pub fn label(&self) -> String {
        match self {
            Self::Disabled => "Disabled".to_owned(),
            Self::Active(count) => format!("Active ({count} bound)"),
            Self::Unavailable(reason) => format!("Unavailable ({reason})"),
        }
    }

    /// Compact status value for the sidebar footer.
    pub fn short_label(&self) -> String {
        match self {
            Self::Disabled => "Off".to_owned(),
            Self::Active(count) => format!("{count} bound"),
            Self::Unavailable(_) => "Unavailable".to_owned(),
        }
    }

    /// Returns `true` when hotkeys are enabled and registered cleanly.
    pub const fn is_active(&self) -> bool {
        matches!(self, Self::Active(n) if *n > 0)
    }
}

/// Errors produced when parsing human-readable accelerator strings.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum HotkeyParseError {
    #[error("shortcut cannot be empty")]
    Empty,
    #[error("shortcut \"{0}\" has an empty segment around '+'")]
    EmptySegment(String),
    #[error("shortcut \"{0}\" must include a main key (not only modifiers)")]
    MissingKey(String),
    #[error("shortcut \"{0}\" must list modifiers before a single main key")]
    MultipleKeysOrWrongOrder(String),
    #[error("unrecognized key \"{0}\"")]
    UnsupportedKey(String),
}

/// Parses an optional accelerator string: blank strings return `Ok(None)`.
pub fn parse_optional_hotkey(input: &str) -> Result<Option<HotKey>, HotkeyParseError> {
    if input.trim().is_empty() {
        return Ok(None);
    }
    parse_hotkey(input).map(Some)
}

/// Parses a human-readable accelerator string into a [`HotKey`].
///
/// Supports modifiers (`Ctrl`/`Control`, `Shift`, `Alt`/`Option`, `Super`/`Meta`/`Cmd`/`Win`,
/// `CmdOrCtrl`) combined with `+` before a single key (`Space`, `P`, `F9`, `Right`, `Up`,
/// `MediaPlayPause`, `MediaTrackNext`, `Numpad0`, etc.).
pub fn parse_hotkey(input: &str) -> Result<HotKey, HotkeyParseError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(HotkeyParseError::Empty);
    }

    let mut mods = Modifiers::empty();
    let mut main_key: Option<Code> = None;

    for raw_token in trimmed.split('+') {
        let token = raw_token.trim();
        if token.is_empty() {
            return Err(HotkeyParseError::EmptySegment(trimmed.to_owned()));
        }

        if main_key.is_some() {
            return Err(HotkeyParseError::MultipleKeysOrWrongOrder(
                trimmed.to_owned(),
            ));
        }

        match parse_modifier_token(token) {
            Some(modifier) => mods |= modifier,
            None => {
                main_key = Some(parse_key_token(token)?);
            }
        }
    }

    let key = main_key.ok_or_else(|| HotkeyParseError::MissingKey(trimmed.to_owned()))?;
    let mods_opt = (!mods.is_empty()).then_some(mods);
    Ok(HotKey::new(mods_opt, key))
}

fn parse_modifier_token(token: &str) -> Option<Modifiers> {
    match token.to_ascii_uppercase().as_str() {
        "CTRL" | "CONTROL" => Some(Modifiers::CONTROL),
        "SHIFT" => Some(Modifiers::SHIFT),
        "ALT" | "OPTION" | "OPT" => Some(Modifiers::ALT),
        "SUPER" | "META" | "CMD" | "COMMAND" | "WIN" | "WINDOWS" => Some(Modifiers::META),
        "CMDORCTRL" | "COMMANDORCTRL" | "CMDORCONTROL" | "COMMANDORCONTROL" => Some(CMD_OR_CTRL),
        _ => None,
    }
}

fn parse_key_token(token: &str) -> Result<Code, HotkeyParseError> {
    let normalized = match token.to_ascii_uppercase().as_str() {
        "RETURN" => "Enter",
        "DEL" => "Delete",
        "INS" => "Insert",
        "PGUP" => "PageUp",
        "PGDN" | "PGDOWN" => "PageDown",
        "PLAYPAUSE" => "MediaPlayPause",
        "MEDIANEXT" => "MediaTrackNext",
        "MEDIAPREV" | "MEDIAPREVIOUS" => "MediaTrackPrevious",
        "VOLUP" => "AudioVolumeUp",
        "VOLDOWN" => "AudioVolumeDown",
        "MUTE" => "AudioVolumeMute",
        _ => token,
    };

    HotKey::from_str(normalized)
        .map(|hk| hk.key)
        .map_err(|_| HotkeyParseError::UnsupportedKey(token.to_owned()))
}

/// Validates every non-empty shortcut in `config`, checking syntax and duplicates.
///
/// Returns either the parsed `(HotkeyAction, HotKey)` pairs or a map of per-action errors.
pub fn validate_config(
    config: &HotkeyConfig,
) -> Result<Vec<(HotkeyAction, HotKey)>, HashMap<HotkeyAction, String>> {
    let mut parsed = Vec::new();
    let mut seen_ids: HashMap<u32, HotkeyAction> = HashMap::new();
    let mut errors: HashMap<HotkeyAction, String> = HashMap::new();

    for action in HotkeyAction::ALL {
        let raw = config.binding(action);
        match parse_optional_hotkey(raw) {
            Ok(Some(hk)) => {
                if let Some(&prev_action) = seen_ids.get(&hk.id()) {
                    errors.insert(
                        action,
                        format!(
                            "Duplicate shortcut (already used by {})",
                            prev_action.label()
                        ),
                    );
                } else {
                    seen_ids.insert(hk.id(), action);
                    parsed.push((action, hk));
                }
            }
            Ok(None) => {}
            Err(err) => {
                errors.insert(action, err.to_string());
            }
        }
    }

    if errors.is_empty() {
        Ok(parsed)
    } else {
        Err(errors)
    }
}

/// Main-thread global hotkey controller with live re-registration and async event emission.
pub struct HotkeyService {
    manager: Option<GlobalHotKeyManager>,
    registered: Vec<HotKey>,
    id_to_action: Arc<Mutex<HashMap<u32, HotkeyAction>>>,
    status: HotkeysStatus,
    binding_errors: HashMap<HotkeyAction, String>,
}

impl HotkeyService {
    /// Initializes the hotkey subsystem, applies `config`, and returns the action receiver.
    ///
    /// Never panics if global hotkeys are unsupported on the current platform or session.
    pub fn start(config: &HotkeyConfig) -> (Self, mpsc::UnboundedReceiver<HotkeyAction>) {
        let (action_tx, action_rx) = mpsc::unbounded_channel();
        let id_to_action = Arc::new(Mutex::new(HashMap::new()));

        let listener_map = Arc::clone(&id_to_action);
        let _ = std::thread::Builder::new()
            .name("twir-hotkey-events".to_owned())
            .spawn(move || {
                run_event_dispatcher(listener_map, action_tx);
            });

        let mut service = Self {
            manager: None,
            registered: Vec::new(),
            id_to_action,
            status: HotkeysStatus::Disabled,
            binding_errors: HashMap::new(),
        };
        service.apply_config(config);
        (service, action_rx)
    }

    /// Re-registers all global shortcuts according to `config` and returns the updated status.
    pub fn apply_config(&mut self, config: &HotkeyConfig) -> HotkeysStatus {
        self.unregister_all();
        self.binding_errors.clear();

        if !config.enabled {
            self.status = HotkeysStatus::Disabled;
            return self.status.clone();
        }

        if let Some(reason) = platform_unavailability_reason() {
            tracing::warn!(reason = %reason, "global hotkeys unavailable in current session");
            self.status = HotkeysStatus::Unavailable(reason);
            return self.status.clone();
        }

        if self.manager.is_none() {
            match GlobalHotKeyManager::new() {
                Ok(mgr) => {
                    self.manager = Some(mgr);
                }
                Err(err) => {
                    let reason = err.to_string();
                    tracing::warn!(error = %reason, "failed to initialize global hotkey manager");
                    self.status = HotkeysStatus::Unavailable(reason);
                    return self.status.clone();
                }
            }
        }

        let Some(manager) = self.manager.as_ref() else {
            self.status = HotkeysStatus::Unavailable("hotkey manager not initialized".to_owned());
            return self.status.clone();
        };

        let mut next_map = HashMap::new();
        let mut seen_ids: HashMap<u32, HotkeyAction> = HashMap::new();
        let mut bound_count = 0usize;

        for action in HotkeyAction::ALL {
            let raw = config.binding(action);
            let parsed = match parse_optional_hotkey(raw) {
                Ok(Some(hk)) => hk,
                Ok(None) => continue,
                Err(err) => {
                    self.binding_errors.insert(action, err.to_string());
                    continue;
                }
            };

            if let Some(&prev) = seen_ids.get(&parsed.id()) {
                self.binding_errors.insert(
                    action,
                    format!("Duplicate shortcut (already used by {})", prev.label()),
                );
                continue;
            }
            seen_ids.insert(parsed.id(), action);

            match register_with_platform_fallback(manager, parsed) {
                Ok(effective_hk) => {
                    self.registered.push(effective_hk);
                    next_map.insert(effective_hk.id(), action);
                    bound_count += 1;
                }
                Err(err) => {
                    tracing::warn!(
                        action = action.id(),
                        binding = raw,
                        error = %err,
                        "failed to register global hotkey"
                    );
                    self.binding_errors
                        .insert(action, format_registration_error(&err));
                }
            }
        }

        {
            let mut guard = self
                .id_to_action
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *guard = next_map;
        }

        self.status = HotkeysStatus::Active(bound_count);
        self.status.clone()
    }

    /// Current registration status.
    pub fn status(&self) -> &HotkeysStatus {
        &self.status
    }

    /// Per-action parse or OS registration error from the last [`Self::apply_config`] call.
    pub fn binding_error(&self, action: HotkeyAction) -> Option<&str> {
        self.binding_errors.get(&action).map(String::as_str)
    }

    /// All per-action errors from the last [`Self::apply_config`] call.
    pub fn binding_errors(&self) -> &HashMap<HotkeyAction, String> {
        &self.binding_errors
    }

    fn unregister_all(&mut self) {
        {
            let mut guard = self
                .id_to_action
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.clear();
        }
        if let Some(manager) = self.manager.as_ref() {
            for hk in self.registered.drain(..) {
                if let Err(err) = manager.unregister(hk) {
                    tracing::debug!(hotkey = %hk, error = %err, "failed to unregister global hotkey");
                }
            }
        } else {
            self.registered.clear();
        }
    }
}

impl Drop for HotkeyService {
    fn drop(&mut self) {
        self.unregister_all();
    }
}

fn register_with_platform_fallback(
    manager: &GlobalHotKeyManager,
    hotkey: HotKey,
) -> Result<HotKey, GlobalHotkeyError> {
    match manager.register(hotkey) {
        Ok(()) => Ok(hotkey),
        #[cfg(any(
            target_os = "linux",
            target_os = "dragonfly",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd"
        ))]
        // On Linux X11, `global-hotkey` maps `Code::MediaPlay` (XF86_AudioPlay) but not
        // `Code::MediaPlayPause`. Fall back transparently so "MediaPlayPause" works cross-platform.
        Err(GlobalHotkeyError::FailedToRegister(_)) if hotkey.key == Code::MediaPlayPause => {
            let fallback = HotKey::new(
                (!hotkey.mods.is_empty()).then_some(hotkey.mods),
                Code::MediaPlay,
            );
            manager.register(fallback)?;
            Ok(fallback)
        }
        Err(err) => Err(err),
    }
}

fn format_registration_error(err: &GlobalHotkeyError) -> String {
    match err {
        GlobalHotkeyError::AlreadyRegistered(_) => {
            "Already registered by another application".to_owned()
        }
        GlobalHotkeyError::FailedToWatchMediaKeyEvent => {
            "Media key hook denied (check OS Accessibility / Input Monitoring permission)"
                .to_owned()
        }
        other => other.to_string(),
    }
}

#[cfg(any(
    target_os = "linux",
    target_os = "dragonfly",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd"
))]
fn platform_unavailability_reason() -> Option<String> {
    let display = std::env::var_os("DISPLAY");
    let wayland = std::env::var_os("WAYLAND_DISPLAY");
    linux_display_unavailability_reason(display.as_deref(), wayland.as_deref())
}

#[cfg(any(
    target_os = "linux",
    target_os = "dragonfly",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    test
))]
fn linux_display_unavailability_reason(
    display: Option<&std::ffi::OsStr>,
    wayland_display: Option<&std::ffi::OsStr>,
) -> Option<String> {
    let has_x11 = display.is_some_and(|v| !v.is_empty());
    if has_x11 {
        return None;
    }
    let has_wayland = wayland_display.is_some_and(|v| !v.is_empty());
    if has_wayland {
        Some("Wayland without XWayland (DISPLAY is not set)".to_owned())
    } else {
        Some("No X11 display available (DISPLAY is not set)".to_owned())
    }
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "dragonfly",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd"
)))]
fn platform_unavailability_reason() -> Option<String> {
    None
}

/// Returns `true` when running under Wayland on Linux (where XWayland global grabs have caveats).
pub fn is_linux_wayland_session() -> bool {
    #[cfg(target_os = "linux")]
    {
        std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

fn run_event_dispatcher(
    id_to_action: Arc<Mutex<HashMap<u32, HotkeyAction>>>,
    action_tx: mpsc::UnboundedSender<HotkeyAction>,
) {
    let receiver = GlobalHotKeyEvent::receiver();
    loop {
        if action_tx.is_closed() {
            break;
        }
        match receiver.recv_timeout(EVENT_POLL_INTERVAL) {
            Ok(event) => {
                if event.state != HotKeyState::Pressed {
                    continue;
                }
                let action = {
                    let guard = id_to_action
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard.get(&event.id).copied()
                };
                if let Some(action) = action {
                    tracing::debug!(action = action.id(), "global hotkey triggered");
                    if action_tx.send(action).is_err() {
                        break;
                    }
                }
            }
            Err(err) => {
                if err.is_disconnected() {
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_modifier_and_key_accelerators() {
        let hk = parse_hotkey("Ctrl+Alt+P").ok();
        assert_eq!(
            hk,
            Some(HotKey::new(
                Some(Modifiers::CONTROL | Modifiers::ALT),
                Code::KeyP
            ))
        );

        let super_f9 = parse_hotkey("Super+Shift+F9").ok();
        assert_eq!(
            super_f9,
            Some(HotKey::new(
                Some(Modifiers::META | Modifiers::SHIFT),
                Code::F9
            ))
        );

        let spaced = parse_hotkey("  ctrl + shift + Space  ").ok();
        assert_eq!(
            spaced,
            Some(HotKey::new(
                Some(Modifiers::CONTROL | Modifiers::SHIFT),
                Code::Space
            ))
        );

        let win_arrow = parse_hotkey("Win+Right").ok();
        assert_eq!(
            win_arrow,
            Some(HotKey::new(Some(Modifiers::META), Code::ArrowRight))
        );

        let cmd_or_ctrl = parse_hotkey("CmdOrCtrl+M").ok();
        assert_eq!(
            cmd_or_ctrl,
            Some(HotKey::new(Some(CMD_OR_CTRL), Code::KeyM))
        );
    }

    #[test]
    fn parses_media_keys_and_aliases() {
        assert_eq!(
            parse_hotkey("MediaPlayPause").ok(),
            Some(HotKey::new(None, Code::MediaPlayPause))
        );
        assert_eq!(
            parse_hotkey("  MediaTrackNext  ").ok(),
            Some(HotKey::new(None, Code::MediaTrackNext))
        );
        assert_eq!(
            parse_hotkey("PlayPause").ok(),
            Some(HotKey::new(None, Code::MediaPlayPause))
        );
        assert_eq!(
            parse_hotkey("MediaNext").ok(),
            Some(HotKey::new(None, Code::MediaTrackNext))
        );
        assert_eq!(
            parse_hotkey("Ctrl+Return").ok(),
            Some(HotKey::new(Some(Modifiers::CONTROL), Code::Enter))
        );
    }

    #[test]
    fn rejects_invalid_accelerators() {
        assert_eq!(parse_hotkey(""), Err(HotkeyParseError::Empty));
        assert_eq!(parse_hotkey("   "), Err(HotkeyParseError::Empty));
        assert!(matches!(
            parse_hotkey("Ctrl+Shift"),
            Err(HotkeyParseError::MissingKey(_))
        ));
        assert!(matches!(
            parse_hotkey("Ctrl+"),
            Err(HotkeyParseError::EmptySegment(_))
        ));
        assert!(matches!(
            parse_hotkey("+Space"),
            Err(HotkeyParseError::EmptySegment(_))
        ));
        assert!(matches!(
            parse_hotkey("Ctrl+A+B"),
            Err(HotkeyParseError::MultipleKeysOrWrongOrder(_))
        ));
        assert!(matches!(
            parse_hotkey("Ctrl+P+Shift"),
            Err(HotkeyParseError::MultipleKeysOrWrongOrder(_))
        ));
        assert!(matches!(
            parse_hotkey("Ctrl+NotARealKey"),
            Err(HotkeyParseError::UnsupportedKey(_))
        ));
    }

    #[test]
    fn optional_hotkey_treats_blank_as_unbound() {
        assert_eq!(parse_optional_hotkey(""), Ok(None));
        assert_eq!(parse_optional_hotkey("   "), Ok(None));
        assert_eq!(
            parse_optional_hotkey("Ctrl+Shift+M"),
            Ok(Some(HotKey::new(
                Some(Modifiers::CONTROL | Modifiers::SHIFT),
                Code::KeyM
            )))
        );
    }

    #[test]
    fn default_config_validates_all_six_unique_bindings() {
        let cfg = HotkeyConfig::default();
        assert!(cfg.enabled);
        let parsed = validate_config(&cfg);
        assert!(parsed.is_ok());
        assert_eq!(parsed.map(|v| v.len()).unwrap_or_default(), 6);
    }

    #[test]
    fn validate_config_detects_duplicates_and_bad_syntax() {
        let cfg = HotkeyConfig {
            skip: "Ctrl+Shift+Space".to_owned(),
            mute_toggle: "Ctrl+InvalidKey".to_owned(),
            ..HotkeyConfig::default()
        };

        let errs = validate_config(&cfg).err().unwrap_or_default();
        assert!(errs.contains_key(&HotkeyAction::Skip));
        assert!(errs.contains_key(&HotkeyAction::MuteToggle));
        assert!(!errs.contains_key(&HotkeyAction::PlayPause));
    }

    #[test]
    fn linux_display_detection_reports_wayland_and_headless_reasons() {
        use std::ffi::OsStr;

        assert_eq!(
            linux_display_unavailability_reason(Some(OsStr::new(":1")), None),
            None
        );
        assert_eq!(
            linux_display_unavailability_reason(
                Some(OsStr::new(":1")),
                Some(OsStr::new("wayland-1"))
            ),
            None
        );
        let wayland_only = linux_display_unavailability_reason(None, Some(OsStr::new("wayland-1")));
        assert!(
            wayland_only
                .as_deref()
                .is_some_and(|msg| msg.contains("Wayland"))
        );
        let headless = linux_display_unavailability_reason(None, None);
        assert!(headless.as_deref().is_some_and(|msg| msg.contains("X11")));
    }

    #[test]
    fn hotkey_config_serde_defaults_backward_compat() {
        let loaded: HotkeyConfig = serde_json::from_str("{}").unwrap_or_default();
        assert_eq!(loaded, HotkeyConfig::default());

        let disabled: HotkeyConfig =
            serde_json::from_str(r#"{"enabled":false,"play_pause":"MediaPlayPause"}"#)
                .unwrap_or_default();
        assert!(!disabled.enabled);
        assert_eq!(disabled.play_pause, "MediaPlayPause");
        assert_eq!(disabled.skip, HotkeyAction::Skip.default_binding());
    }

    #[test]
    fn status_labels_are_clear() {
        assert_eq!(HotkeysStatus::Disabled.label(), "Disabled");
        assert_eq!(HotkeysStatus::Active(6).label(), "Active (6 bound)");
        assert_eq!(
            HotkeysStatus::Unavailable("No X11".to_owned()).label(),
            "Unavailable (No X11)"
        );
        assert!(HotkeysStatus::Active(1).is_active());
        assert!(!HotkeysStatus::Active(0).is_active());
        assert!(!HotkeysStatus::Disabled.is_active());
    }

    #[test]
    fn service_starts_disabled_without_panicking() {
        let cfg = HotkeyConfig {
            enabled: false,
            ..HotkeyConfig::default()
        };
        let (service, rx) = HotkeyService::start(&cfg);
        assert_eq!(service.status(), &HotkeysStatus::Disabled);
        assert!(service.binding_errors().is_empty());
        drop(rx);
    }
}
