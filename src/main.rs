//! Canora — a music player for local files, Navidrome/Subsonic and Jellyfin.

mod config;
mod covers;
mod decode;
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
mod mpris;
mod player;
mod remote;
mod secrets;
mod smart;
mod source;
mod stats;
mod ui;
mod update;

const HELP: &str = "\
Canora — music player for local files, Navidrome/Subsonic and Jellyfin.

Usage: canora [option]
       canora <file, folder or playlist>...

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
        "--" | "--updated" => return None,
        other if other.starts_with('-') => {
            eprintln!("canora: unknown option {other}; see canora --help");
            return Some(2);
        }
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

/// The files to play that were named on the command line. Options are left
/// out: an update from an older version starts with some of its own.
fn files(args: impl Iterator<Item = std::ffi::OsString>) -> Vec<std::path::PathBuf> {
    let absolute = |arg: std::ffi::OsString| {
        let url = arg.to_str().and_then(|a| a.strip_prefix("file://"));
        match url {
            Some(path) => Some(m3u::percent_decode(path).into()),
            None => std::path::absolute(arg).ok(),
        }
    };
    let mut options = true;
    args.filter(|arg| {
        let option = options && arg.as_encoded_bytes().starts_with(b"-");
        options &= arg != "--";
        !option
    })
    .filter_map(absolute)
    .collect()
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
    if updated {
        update::refresh_menu_entry();
    }
    let files = files(std::env::args_os().skip(1));
    let Some((_guard, listener)) = slot else {
        if files.is_empty() {
            instance::send("show");
        } else {
            instance::send_files(&files);
        }
        return Ok(());
    };

    let config = config::Config::load();
    let _ = config.save();
    let registry = source::Registry::default();
    let local = library::LocalLibrary::from_cache();
    registry.insert(model::LOCAL_SOURCE, local.clone());

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Canora")
        .with_app_id("canora")
        .with_inner_size(window_size(&config))
        .with_min_inner_size(config::SMALLEST_WINDOW);
    // Asking for "not maximized" makes some window managers resize it.
    if config.maximized {
        viewport = viewport.with_maximized(true);
    }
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
            if !files.is_empty() {
                let _ = tx.send(instance::Request::Open(files));
            }
            instance::serve(listener, player.clone(), tx, wake);
            Ok(Box::new(ui::App::new(
                cc, config, registry, local, player, eq, history, rx,
            )))
        }),
    )
}

/// Debug builds take another size from `CANORA_SIZE`, as `1320x840`.
fn window_size(config: &config::Config) -> [f32; 2] {
    #[cfg(debug_assertions)]
    if let Ok(size) = std::env::var("CANORA_SIZE")
        && let Some((w, h)) = size.split_once('x')
        && let (Ok(w), Ok(h)) = (w.parse(), h.parse())
    {
        return [w, h];
    }
    config.window.unwrap_or([1320.0, 840.0])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_told_from_options() {
        let found = |args: &[&str]| -> Vec<String> {
            files(args.iter().map(|a| a.into()))
                .into_iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect()
        };
        assert!(found(&["--updated", "--show"]).is_empty());
        assert_eq!(
            found(&["/a b.mp3", "file:///c%20d.flac"]),
            ["/a b.mp3", "/c d.flac"]
        );
        let odd = found(&["--", "-odd.mp3", "--"]);
        assert_eq!(odd.len(), 2);
        assert!(odd[0].starts_with('/') && odd[0].ends_with("/-odd.mp3"));
    }
}
