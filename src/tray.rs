//! Cross-platform System Tray integration.
//!
//! - Linux: `ksni` (StatusNotifierItem over DBus/zbus — zero GTK/C dependencies, Wayland + X11).
//! - Windows & macOS: `tray-icon` (native Shell_NotifyIcon / NSStatusItem).

use tokio::sync::mpsc;

/// User actions triggered from the OS system tray icon or context menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    ShowWindow,
    ToggleMiniPlayer,
    TogglePlayPause,
    Skip,
    ToggleMute,
    Quit,
}

/// Generates a crisp 32x32 Twir brand badge icon in RGBA8 format (purple circle + white wave/T).
fn generate_tray_rgba32() -> (Vec<u8>, u32, u32) {
    let size = 32u32;
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    let center = (size as f32 - 1.0) * 0.5;
    let radius = 14.5_f32;

    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 - center;
            let dy = y as f32 - center;
            let dist = (dx * dx + dy * dy).sqrt();
            let idx = ((y * size + x) * 4) as usize;
            if dist <= radius {
                // Smooth anti-aliased edge
                let alpha = ((radius - dist).clamp(0.0, 1.0) * 255.0).round() as u8;
                // White stylized "T" emblem in the center
                let in_top_bar = (9..=13).contains(&y) && (9..=22).contains(&x);
                let in_stem = (13..=23).contains(&y) && (14..=17).contains(&x);
                if in_top_bar || in_stem {
                    rgba[idx] = 255;
                    rgba[idx + 1] = 255;
                    rgba[idx + 2] = 255;
                    rgba[idx + 3] = 255;
                } else {
                    // Twir Indigo-Purple (#6366F1 -> #8B5CF6 subtle gradient)
                    let t = (y as f32 / size as f32).clamp(0.0, 1.0);
                    rgba[idx] = (99.0 + t * 40.0) as u8;
                    rgba[idx + 1] = (102.0 - t * 10.0) as u8;
                    rgba[idx + 2] = (241.0 + t * 5.0) as u8;
                    rgba[idx + 3] = alpha;
                }
            }
        }
    }
    (rgba, size, size)
}

#[cfg(target_os = "linux")]
mod imp {
    use super::*;
    use ksni::TrayMethods as _;

    struct TwirKsniTray {
        tx: mpsc::UnboundedSender<TrayAction>,
        argb_icon: ksni::Icon,
    }

    impl ksni::Tray for TwirKsniTray {
        fn id(&self) -> String {
            "app.twir.desktop".to_owned()
        }

        fn title(&self) -> String {
            "Twir Desktop".to_owned()
        }

        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            vec![self.argb_icon.clone()]
        }

        fn activate(&mut self, _x: i32, _y: i32) {
            let _ = self.tx.send(TrayAction::ShowWindow);
        }

        fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
            use ksni::menu::*;
            vec![
                StandardItem {
                    label: "Show Twir Desktop".to_owned(),
                    activate: Box::new(|this: &mut Self| {
                        let _ = this.tx.send(TrayAction::ShowWindow);
                    }),
                    ..Default::default()
                }
                .into(),
                StandardItem {
                    label: "Toggle Mini-Player".to_owned(),
                    activate: Box::new(|this: &mut Self| {
                        let _ = this.tx.send(TrayAction::ToggleMiniPlayer);
                    }),
                    ..Default::default()
                }
                .into(),
                MenuItem::Separator,
                StandardItem {
                    label: "Play / Pause".to_owned(),
                    activate: Box::new(|this: &mut Self| {
                        let _ = this.tx.send(TrayAction::TogglePlayPause);
                    }),
                    ..Default::default()
                }
                .into(),
                StandardItem {
                    label: "Skip Track".to_owned(),
                    activate: Box::new(|this: &mut Self| {
                        let _ = this.tx.send(TrayAction::Skip);
                    }),
                    ..Default::default()
                }
                .into(),
                StandardItem {
                    label: "Mute / Unmute".to_owned(),
                    activate: Box::new(|this: &mut Self| {
                        let _ = this.tx.send(TrayAction::ToggleMute);
                    }),
                    ..Default::default()
                }
                .into(),
                MenuItem::Separator,
                StandardItem {
                    label: "Quit Twir Desktop".to_owned(),
                    activate: Box::new(|this: &mut Self| {
                        let _ = this.tx.send(TrayAction::Quit);
                    }),
                    ..Default::default()
                }
                .into(),
            ]
        }
    }

    pub struct TrayService {
        _guard: tokio::task::JoinHandle<()>,
    }

    impl TrayService {
        pub fn start(rt: &tokio::runtime::Handle) -> (Self, mpsc::UnboundedReceiver<TrayAction>) {
            let (tx, rx) = mpsc::unbounded_channel();
            let (rgba, w, h) = generate_tray_rgba32();
            // ksni expects ARGB32 network byte order (A, R, G, B).
            let mut argb = Vec::with_capacity(rgba.len());
            for px in rgba.as_chunks::<4>().0 {
                argb.push(px[3]);
                argb.push(px[0]);
                argb.push(px[1]);
                argb.push(px[2]);
            }
            let icon = ksni::Icon {
                width: w as i32,
                height: h as i32,
                data: argb,
            };
            let tray = TwirKsniTray {
                tx,
                argb_icon: icon,
            };
            let handle = rt.spawn(async move {
                match tray.spawn().await {
                    Ok(_tray_handle) => {
                        tracing::info!("Linux StatusNotifierItem system tray registered");
                        std::future::pending::<()>().await;
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "Linux system tray unavailable");
                    }
                }
            });
            (Self { _guard: handle }, rx)
        }
    }
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
mod imp {
    use super::*;
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{
        Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    };

    pub struct TrayService {
        _tray: Option<TrayIcon>,
    }

    impl TrayService {
        pub fn start(rt: &tokio::runtime::Handle) -> (Self, mpsc::UnboundedReceiver<TrayAction>) {
            let (tx, rx) = mpsc::unbounded_channel();
            let menu = Menu::new();
            let show_item = MenuItem::new("Show Twir Desktop", true, None);
            let mini_item = MenuItem::new("Toggle Mini-Player", true, None);
            let play_item = MenuItem::new("Play / Pause", true, None);
            let skip_item = MenuItem::new("Skip Track", true, None);
            let mute_item = MenuItem::new("Mute / Unmute", true, None);
            let quit_item = MenuItem::new("Quit Twir Desktop", true, None);

            let _ = menu.append(&show_item);
            let _ = menu.append(&mini_item);
            let _ = menu.append(&PredefinedMenuItem::separator());
            let _ = menu.append(&play_item);
            let _ = menu.append(&skip_item);
            let _ = menu.append(&mute_item);
            let _ = menu.append(&PredefinedMenuItem::separator());
            let _ = menu.append(&quit_item);

            let (rgba, w, h) = generate_tray_rgba32();
            let tray = Icon::from_rgba(rgba, w, h).ok().and_then(|icon| {
                TrayIconBuilder::new()
                    .with_menu(Box::new(menu))
                    .with_tooltip("Twir Desktop")
                    .with_icon(icon)
                    .build()
                    .map_err(|err| {
                        tracing::warn!(error = %err, "failed to create system tray icon");
                        err
                    })
                    .ok()
            });

            let show_id = show_item.id().clone();
            let mini_id = mini_item.id().clone();
            let play_id = play_item.id().clone();
            let skip_id = skip_item.id().clone();
            let mute_id = mute_item.id().clone();
            let quit_id = quit_item.id().clone();

            rt.spawn(async move {
                loop {
                    while let Ok(ev) = MenuEvent::receiver().try_recv() {
                        let action = if ev.id == show_id {
                            Some(TrayAction::ShowWindow)
                        } else if ev.id == mini_id {
                            Some(TrayAction::ToggleMiniPlayer)
                        } else if ev.id == play_id {
                            Some(TrayAction::TogglePlayPause)
                        } else if ev.id == skip_id {
                            Some(TrayAction::Skip)
                        } else if ev.id == mute_id {
                            Some(TrayAction::ToggleMute)
                        } else if ev.id == quit_id {
                            Some(TrayAction::Quit)
                        } else {
                            None
                        };
                        if let Some(a) = action {
                            let _ = tx.send(a);
                        }
                    }
                    while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
                        if let TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            ..
                        } = ev
                        {
                            let _ = tx.send(TrayAction::ShowWindow);
                        }
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
                }
            });

            (Self { _tray: tray }, rx)
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
mod imp {
    use super::*;

    pub struct TrayService;

    impl TrayService {
        pub fn start(_rt: &tokio::runtime::Handle) -> (Self, mpsc::UnboundedReceiver<TrayAction>) {
            let (_tx, rx) = mpsc::unbounded_channel();
            (Self, rx)
        }
    }
}

pub use imp::TrayService;
