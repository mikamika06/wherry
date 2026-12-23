pub mod app;
pub mod args;
pub mod bench;
pub mod browse;
pub mod compare;
pub mod connect;
pub mod dev;
pub mod dialogs;
pub mod edit;
pub mod filters;
pub mod firstrun;
pub mod fmt;
pub mod icons;
pub mod localfs;
pub mod logview;
pub mod model;
pub mod pane;
pub mod prompt;
pub mod queue;
pub mod settings;
pub mod sites;
pub mod speedlimit;
pub mod sync;
pub mod tabs;
pub mod theme;
pub mod ui;

use std::sync::Arc;
use std::time::{Instant, SystemTime};

use eframe::egui;

pub fn native_options() -> eframe::NativeOptions {
    eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Wherry")
            .with_app_id("wherry")
            .with_inner_size([1200.0, 780.0])
            .with_min_inner_size([760.0, 480.0])
            .with_drag_and_drop(true)
            .with_icon(Arc::new(icons::app_icon(128))),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    }
}

pub fn run(args: args::Args, main_entered: Instant, main_entered_wall: SystemTime) -> eframe::Result {
    let bench = bench::Bench::from_env(main_entered, main_entered_wall);
    eframe::run_native(
        "Wherry",
        native_options(),
        Box::new(move |cc| Ok(Box::new(app::WherryApp::new(cc, args, bench)))),
    )
}
