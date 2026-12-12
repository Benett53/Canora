//! Canora — a music player for local files, Navidrome/Subsonic and Jellyfin.

mod config;
mod covers;
mod discover;
mod eq;
mod fade;
mod history;
mod instance;
mod library;
mod loudness;
mod m3u;
mod mix;
mod model;
mod player;
mod remote;
mod secrets;
mod smart;
mod source;
mod ui;
mod update;

use std::sync::Arc;

const HELP: &str = "\
Canora — music player for local files, Navidrome/Subsonic and Jellyfin.

Usage: canora [option]

  --toggle     play or pause in the running copy
  --next       next track
  --previous   previous track
  --quit       quit the running copy
  --version    print the version

Media keys and desktop widgets control Canora through MPRIS.
";

fn command_line() -> Option<i32> {
    let first = std::env::args().nth(1)?;
    let request = match first.as_str() {
        "--help" | "-h" => {
            print!("{HELP}");
            return Some(0);
        }
        "--version" => {
            println!("canora {}", env!("CARGO_PKG_VERSION"));
            return Some(0);
        }
        "--remove-logins" => {
            // Used by `uninstall.sh --purge`.
            for server in config::Config::load().servers {
                secrets::delete(&server.id);
            }
            return Some(0);
        }
        "--toggle" => "toggle",
        "--next" => "next",
        "--previous" => "previous",
        "--quit" => "quit",
        _ => return None,
    };
    // `--quit` without a running copy is not an error: nothing to quit.
    if instance::send(request) || request == "quit" {
        Some(0)
    } else {
        eprintln!("canora: Canora is not running");
        Some(1)
    }
}

fn renderer_options() -> egui_wgpu::WgpuConfiguration {
    use egui_wgpu::wgpu;
    let mut configuration = egui_wgpu::WgpuConfiguration::default();
    if let egui_wgpu::WgpuSetup::CreateNew(setup) = &mut configuration.wgpu_setup {
        // `WGPU_BACKEND=gl` forces OpenGL, e.g. for a broken Vulkan driver.
        setup.instance_descriptor.backends =
            wgpu::Backends::from_env().unwrap_or(wgpu::Backends::VULKAN | wgpu::Backends::GL);
        // An integrated GPU is plenty and leaves a discrete card asleep.
        setup.power_preference = wgpu::PowerPreference::LowPower;
    }
    configuration
}

fn main() -> eframe::Result<()> {
    if let Some(code) = command_line() {
        std::process::exit(code);
    }

    // Started by an update: the old copy may still hold the slot briefly.
    let updated = std::env::args().any(|a| a == "--updated");
    let mut slot = instance::acquire();
    for _ in 0..50 {
        if slot.is_some() || !updated {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
        slot = instance::acquire();
    }
    let Some((_guard, listener)) = slot else {
        instance::send("show");
        return Ok(());
    };

    let config = config::Config::load();
    let _ = config.save();
    let registry = source::Registry::default();
    let local = Arc::new(library::LocalLibrary::from_cache());
    registry.insert(model::LOCAL_SOURCE, local.clone());

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Canora")
        .with_app_id("canora")
        .with_inner_size(window_size())
        .with_min_inner_size([980.0, 640.0]);
    if let Ok(icon) = image::load_from_memory(include_bytes!("../assets/icon-256.png")) {
        let icon = icon.to_rgba8();
        let (width, height) = icon.dimensions();
        viewport = viewport.with_icon(egui::IconData {
            rgba: icon.into_raw(),
            width,
            height,
        });
    }

    let options = eframe::NativeOptions {
        viewport,
        wgpu_options: renderer_options(),
        ..Default::default()
    };

    eframe::run_native(
        "Canora",
        options,
        Box::new(move |cc| {
            let ctx = cc.egui_ctx.clone();
            let wake = move || ctx.request_repaint();
            let eq = eq::EqShared::new(config.eq_enabled, config.eq_gains);
            let history = history::History::load(config.keep_history);
            let player = player::spawn(
                registry.clone(),
                player::Options {
                    volume: config.volume,
                    shuffle: config.shuffle,
                    repeat: config.repeat,
                    quality: config.quality,
                    scrobble: config.scrobble,
                    eq: eq.clone(),
                    even_volume: config.even_volume,
                    crossfade: config.crossfade,
                    history: history.clone(),
                },
                wake.clone(),
            );
            let (tx, rx) = std::sync::mpsc::channel();
            instance::serve(listener, player.clone(), tx, wake);
            Ok(Box::new(ui::App::new(
                cc, config, registry, local, player, eq, history, rx,
            )))
        }),
    )
}

/// Debug builds take another size from `CANORA_SIZE`, as `1320x840`.
fn window_size() -> [f32; 2] {
    #[cfg(debug_assertions)]
    if let Ok(size) = std::env::var("CANORA_SIZE")
        && let Some((w, h)) = size.split_once('x')
        && let (Ok(w), Ok(h)) = (w.parse(), h.parse())
    {
        return [w, h];
    }
    [1320.0, 840.0]
}
