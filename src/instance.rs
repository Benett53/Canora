//! Single instance.
//!
//! The running copy listens on a Unix socket in the user's runtime folder
//! (only the user can open it). A second start asks it to show its window;
//! the control options (`--toggle`, `--next`, …), files to play and the
//! installer's `--quit` arrive the same way.

use std::ffi::OsStr;
use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use crate::player::{self, Command};

pub enum Request {
    Show,
    /// Play these files, folders and playlists.
    Open(Vec<PathBuf>),
}

/// First word of a request to open files; their paths follow, each ended by
/// a zero byte.
const OPEN: &[u8] = b"open\n";
/// Longest request that is read.
const MAX_REQUEST: usize = 1 << 20;

pub struct Guard {
    path: PathBuf,
}

impl Drop for Guard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn socket_path() -> PathBuf {
    // Without a runtime folder the one for state serves as well. `/tmp` would
    // not: anybody could wait there for the requests, or keep Canora from
    // starting.
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|dir| dir.is_dir())
        .unwrap_or_else(|| {
            let dir = crate::config::state_dir();
            let _ = crate::config::private_dir(&dir);
            dir
        });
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
            for stream in listener.incoming().flatten() {
                let message = receive(stream);
                if let Some(paths) = message.strip_prefix(OPEN) {
                    let _ = ui.send(Request::Open(paths_in(paths)));
                    wake();
                    continue;
                }
                match String::from_utf8_lossy(&message).trim() {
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

/// Everything the other side has to say. A silent or a slow one cannot hold
/// the listener for long.
fn receive(mut stream: UnixStream) -> Vec<u8> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
    let start = Instant::now();
    let mut message = Vec::new();
    let mut part = [0u8; 4096];
    while start.elapsed() < Duration::from_secs(2) {
        match stream.read(&mut part) {
            Ok(n) if n > 0 && message.len() + n <= MAX_REQUEST => {
                message.extend_from_slice(&part[..n]);
            }
            _ => break,
        }
    }
    message
}

fn paths_in(message: &[u8]) -> Vec<PathBuf> {
    message
        .split(|b| *b == 0)
        .map(|path| PathBuf::from(OsStr::from_bytes(path)))
        .filter(|path| path.is_absolute())
        .collect()
}

/// Ask the running copy to play `files`. `false` if none runs.
pub fn send_files(files: &[PathBuf]) -> bool {
    let mut message = OPEN.to_vec();
    for file in files {
        message.extend_from_slice(file.as_os_str().as_bytes());
        message.push(0);
    }
    UnixStream::connect(socket_path())
        .and_then(|mut s| s.write_all(&message))
        .is_ok()
}

/// Send `request` to the running copy. `false` if none runs.
pub fn send(request: &str) -> bool {
    UnixStream::connect(socket_path())
        .and_then(|mut s| s.write_all(format!("{request}\n").as_bytes()))
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_keep_odd_file_names() {
        let (mut ours, theirs) = UnixStream::pair().unwrap();
        let odd = b"/music/a\nb \xff.mp3";
        let mut message = OPEN.to_vec();
        for path in [&odd[..], b"relative.mp3", b"/music/c.flac"] {
            message.extend_from_slice(path);
            message.push(0);
        }
        ours.write_all(&message).unwrap();
        drop(ours);
        let got = receive(theirs);
        let paths = paths_in(got.strip_prefix(OPEN).unwrap());
        assert_eq!(paths.len(), 2);
        assert_eq!(paths[0].as_os_str().as_bytes(), odd);
        assert_eq!(paths[1], PathBuf::from("/music/c.flac"));
    }
}
