#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod app_data;
mod artwork;
mod diagnostics;
mod edge_login;
mod embed_page;
mod i18n;
mod native;
mod network_retry;
mod playback;
mod player;
mod preferences;
mod services;
mod stream;
mod telegram;
mod twitch_page;
mod updater;
mod web_player;

use eframe::egui;
use std::sync::Arc;

const APP_NAME: &str = "Stream Player";
const OFFICIAL_ONLY: bool = cfg!(feature = "official-only");

fn main() -> eframe::Result<()> {
    let icon = Arc::new(
        eframe::icon_data::from_png_bytes(include_bytes!("../assets/desk-icon.png"))
            .expect("embedded application icon"),
    );
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Glow,
        viewport: egui::ViewportBuilder::default()
            .with_title(APP_NAME)
            .with_icon(icon.clone())
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([860.0, 570.0]),
        ..Default::default()
    };
    eframe::run_native(
        APP_NAME,
        options,
        Box::new(move |cc| Ok(Box::new(app::Desk::new(cc, &icon)?))),
    )
}
