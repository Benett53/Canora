//! Music servers.

pub mod jellyfin;
pub mod subsonic;

use std::sync::Arc;

use crate::config::{Config, ServerConfig, ServerKind};
use crate::secrets;
use crate::source::{Backend, Result};

/// Build the backend for a configured server from its stored secret.
pub fn connect(server: &ServerConfig, config: &Config) -> Result<Arc<dyn Backend>> {
    let secret = secrets::load(&server.id).ok_or("no stored login; sign in again")?;
    Ok(match server.kind {
        ServerKind::Subsonic => Arc::new(subsonic::Subsonic::new(
            &server.id,
            &server.url,
            &server.username,
            &secret,
        )),
        ServerKind::Jellyfin => Arc::new(jellyfin::Jellyfin::new(
            &server.id,
            &server.url,
            &server.user_id,
            &secret,
            &config.device_id,
        )),
    })
}

/// What a successful sign-in produced: the secret to keep and, for
/// Jellyfin, the user id.
pub struct SignIn {
    pub secret: String,
    pub user_id: String,
}

/// Check the login against the server before anything is saved.
pub fn sign_in(
    kind: ServerKind,
    url: &str,
    username: &str,
    password: &str,
    device_id: &str,
) -> Result<SignIn> {
    match kind {
        ServerKind::Subsonic => {
            subsonic::Subsonic::new("test", url, username, password).ping()?;
            Ok(SignIn {
                secret: password.to_string(),
                user_id: String::new(),
            })
        }
        ServerKind::Jellyfin => {
            let (user_id, token) = jellyfin::login(url, username, password, device_id)?;
            Ok(SignIn {
                secret: token,
                user_id,
            })
        }
    }
}

/// Against a real or stand-in server:
/// `CANORA_TEST_SUBSONIC=http://… CANORA_TEST_JELLYFIN=http://… CANORA_TEST_USER=…
/// CANORA_TEST_PASSWORD=… cargo test -- --ignored`
#[cfg(test)]
mod live {
    use super::*;
    use crate::config::StreamQuality;
    use crate::source::Registry;
    use rodio::Source;

    fn env(name: &str) -> Option<String> {
        std::env::var(name).ok().filter(|v| !v.is_empty())
    }

    fn exercise(id: &str, backend: Arc<dyn Backend>) {
        let albums = backend.albums().expect("albums");
        assert!(!albums.is_empty(), "no albums");
        let tracks = backend.album_tracks(&albums[0].id).expect("tracks");
        assert!(!tracks.is_empty(), "no tracks");
        assert!(tracks.iter().all(|t| t.duration > 0.0));
        let word = tracks[0]
            .title
            .split_whitespace()
            .next()
            .unwrap()
            .to_string();
        assert!(!backend.search_tracks(&word).expect("search").is_empty());
        let cover = backend
            .cover(albums[0].cover.as_deref().expect("cover id"), 256)
            .expect("cover");
        assert!(image::load_from_memory(&cover).is_ok());

        let registry = Registry::default();
        registry.insert(id, backend.clone());
        let mut track = tracks[0].clone();
        track.source = id.to_string();
        let started = std::time::Instant::now();
        let loaded =
            crate::player::open_track(&registry, &track, StreamQuality::Original).expect("open");
        eprintln!("{id}: opened in {:?}", started.elapsed());
        let mut decoder = loaded.into_decoder();
        let rate = decoder.sample_rate().get() as usize * decoder.channels().get() as usize;
        assert_eq!(
            decoder.by_ref().take(rate).count(),
            rate,
            "one second of audio"
        );
        decoder
            .try_seek(std::time::Duration::from_secs(60))
            .expect("seek");
        assert_eq!(
            decoder.by_ref().take(rate).count(),
            rate,
            "audio after seeking"
        );
        backend.now_playing(&track);
        backend.scrobble(&track);
    }

    #[test]
    #[ignore]
    fn subsonic_server() {
        let (Some(url), Some(user), Some(pw)) = (
            env("CANORA_TEST_SUBSONIC"),
            env("CANORA_TEST_USER"),
            env("CANORA_TEST_PASSWORD"),
        ) else {
            return;
        };
        assert!(sign_in(ServerKind::Subsonic, &url, &user, "wrong", "d").is_err());
        let signed = sign_in(ServerKind::Subsonic, &url, &user, &pw, "d").expect("sign in");
        exercise(
            "s",
            Arc::new(subsonic::Subsonic::new("s", &url, &user, &signed.secret)),
        );
    }

    #[test]
    #[ignore]
    fn jellyfin_server() {
        let (Some(url), Some(user), Some(pw)) = (
            env("CANORA_TEST_JELLYFIN"),
            env("CANORA_TEST_USER"),
            env("CANORA_TEST_PASSWORD"),
        ) else {
            return;
        };
        let err = sign_in(ServerKind::Jellyfin, &url, &user, "wrong", "dev-1")
            .err()
            .expect("must fail");
        assert!(err.contains("wrong"), "{err}");
        let signed = sign_in(ServerKind::Jellyfin, &url, &user, &pw, "dev-1").expect("sign in");
        exercise(
            "j",
            Arc::new(jellyfin::Jellyfin::new(
                "j",
                &url,
                &signed.user_id,
                &signed.secret,
                "dev-1",
            )),
        );
    }
}
