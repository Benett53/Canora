//! Single instance.
//!
//! The running copy listens on a Unix socket in the user's runtime folder
//! (only the user can open it). A second start asks it to show its window;
//! the control options (`--toggle`, `--next`, …) and the installer's
//! `--quit` arrive the same way.

use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::mpsc::Sender;

use crate::player::{self, Command};

pub enum Request {
    Show,
}

pub struct Guard {
    path: PathBuf,
}

impl Drop for Guard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn socket_path() -> PathBuf {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let suffix = match std::env::var("CANORA_HOME") {
        Ok(path) if !path.trim().is_empty() => {
            format!("-{:x}", crate::config::fnv(path.as_bytes()))
        }
        _ => String::new(),
    };
    dir.join(format!("canora{suffix}.sock"))
}

/// Claim the slot; `None` when another copy runs.
pub fn acquire() -> Option<(Guard, UnixListener)> {
    let path = socket_path();
    let listener = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(_) => {
            if UnixStream::connect(&path).is_ok() {
                return None;
            }
            let _ = std::fs::remove_file(&path);
            UnixListener::bind(&path).ok()?
        }
    };
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    Some((Guard { path }, listener))
}

/// Serve requests from later starts.
pub fn serve(
    listener: UnixListener,
    player: player::Handle,
    ui: Sender<Request>,
    wake: impl Fn() + Send + 'static,
) {
    let _ = std::thread::Builder::new()
        .name("canora-instance".into())
        .spawn(move || {
            for mut stream in listener.incoming().flatten() {
                // Requests are single short words; a silent client cannot
                // hold the listener.
                let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(1)));
                let mut buf = [0u8; 64];
                let n = stream.read(&mut buf).unwrap_or(0);
                let line = String::from_utf8_lossy(&buf[..n]);
                match line.trim() {
                    "show" => {
                        let _ = ui.send(Request::Show);
                        wake();
                    }
                    "toggle" => player.send(Command::Toggle),
                    "next" => player.send(Command::Next),
                    "previous" => player.send(Command::Previous),
                    "quit" => {
                        // Works even when the window draws no frames.
                        player.shutdown();
                        std::process::exit(0);
                    }
                    _ => {}
                }
            }
        });
}

/// Send `request` to the running copy. `false` if none runs.
pub fn send(request: &str) -> bool {
    UnixStream::connect(socket_path())
        .and_then(|mut s| s.write_all(format!("{request}\n").as_bytes()))
        .is_ok()
}
