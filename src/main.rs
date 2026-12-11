//! Twir Desktop — native GPUI companion for Twir.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod autostart;
mod config;
mod cookies;
mod discord_rpc;
mod ducking;
mod ejs;
mod history;
mod hotkeys;
mod innertube;
mod lyrics;
mod oauth;
mod obs_ws;
mod overlay_server;
mod player;
mod stream;
mod system_media;
mod tray;
mod twir_api;
mod ui;
mod updater;
mod video;

use std::sync::Arc;

use gpui_kit::*;
use tracing_subscriber::EnvFilter;

fn main() {
    // Velopack MUST run before any application initialization so install/update hooks work.
    updater::init_velopack();

    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("twir_desktop=info")),
        )
        .init();

    let store = match config::AppStore::open_default() {
        Ok(store) => store,
        Err(err) => {
            tracing::error!(error = %err, "failed to open application config store");
            return;
        }
    };

    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(rt) => Arc::new(rt),
        Err(err) => {
            tracing::error!(error = %err, "failed to start tokio runtime");
            return;
        }
    };

    let launch = parse_launch_options();
    let app_rt = Arc::clone(&rt);
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            ui::theme::apply_beta_theme(cx);

            let (init_w, init_h) = launch.window_size.unwrap_or((1180., 760.));
            let bounds = Bounds::centered(None, size(px(init_w), px(init_h)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(560.), px(480.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Twir Desktop".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };

            let store = store.clone();
            let rt = Arc::clone(&app_rt);
            let launch_opts = launch.clone();
            if let Err(err) = gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| ui::TwirDesktopApp::new(store, rt, launch_opts, window, cx))
            }) {
                tracing::error!(error = %err, "failed to open main window");
            }
            cx.activate(true);
        });
}

fn parse_launch_options() -> ui::LaunchOptions {
    let mut opts = ui::LaunchOptions::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--tab" => {
                if let Some(tab) = args.next() {
                    match tab.to_ascii_lowercase().as_str() {
                        "sr" | "playback" => {
                            opts.initial_tab = Some(ui::NavTab::SongRequests);
                            opts.initial_sr_sub_tab = Some(ui::SongRequestsSubTab::Playback);
                        }
                        "playlist" => {
                            opts.initial_tab = Some(ui::NavTab::SongRequests);
                            opts.initial_sr_sub_tab = Some(ui::SongRequestsSubTab::Playlist);
                        }
                        "history" => {
                            opts.initial_tab = Some(ui::NavTab::SongRequests);
                            opts.initial_sr_sub_tab = Some(ui::SongRequestsSubTab::History);
                        }
                        "sr-settings" => {
                            opts.initial_tab = Some(ui::NavTab::SongRequests);
                            opts.initial_sr_sub_tab = Some(ui::SongRequestsSubTab::Settings);
                        }
                        "stream" | "obs" => {
                            opts.initial_tab = Some(ui::NavTab::StreamControls);
                        }
                        "hotkeys" => {
                            opts.initial_tab = Some(ui::NavTab::Hotkeys);
                        }
                        "discord" => {
                            opts.initial_tab = Some(ui::NavTab::DiscordRpc);
                        }
                        "settings" => {
                            opts.initial_tab = Some(ui::NavTab::AppSettings);
                        }
                        _ => {}
                    }
                }
            }
            "--mini-player" => opts.open_mini_player = true,
            "--whats-new" => opts.open_whats_new = true,
            "--size" => {
                if let Some(raw) = args.next()
                    && let Some((w_str, h_str)) = raw.split_once('x')
                    && let (Ok(w), Ok(h)) = (w_str.parse::<f32>(), h_str.parse::<f32>())
                {
                    opts.window_size = Some((w.clamp(560., 3840.), h.clamp(480., 2160.)));
                }
            }
            _ => {}
        }
    }
    opts
}
