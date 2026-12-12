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
    use crate::model::Album;
    use crate::source::{Favourite, Registry};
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

    /// Songs, playlists and the Auto DJ. Creates and deletes a playlist
    /// called "Canora test" on the server.
    fn exercise_lists(backend: Arc<dyn Backend>) {
        use crate::mix::Seed;
        use std::collections::HashSet;
        let songs = backend.songs().expect("songs");
        assert!(songs.len() >= 4, "too few songs");
        let unique: HashSet<&str> = songs.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(unique.len(), songs.len(), "songs repeat across pages");

        let first: Vec<_> = songs[..3].to_vec();
        let created = backend
            .save_playlist(None, "Canora test", &first)
            .expect("create");
        assert_eq!(created.name, "Canora test");
        assert_eq!(created.track_count, 3);
        let listed = backend.playlists().expect("playlists");
        assert!(listed.iter().any(|p| p.id == created.id), "not listed");
        let ids = |t: &[crate::model::Track]| t.iter().map(|t| t.id.clone()).collect::<Vec<_>>();
        let back = backend.playlist_tracks(&created.id).expect("tracks");
        assert_eq!(ids(&back), ids(&first));

        let changed = vec![songs[3].clone(), songs[0].clone()];
        let saved = backend
            .save_playlist(Some(&created.id), "Canora test 2", &changed)
            .expect("save");
        assert_eq!(saved.name, "Canora test 2");
        let back = backend.playlist_tracks(&saved.id).expect("tracks");
        assert_eq!(ids(&back), ids(&changed));

        let none = HashSet::new();
        let any = backend.mix(&Seed::Everything, 5, &none).expect("mix");
        assert!(!any.is_empty() && any.len() <= 5);
        if let Some(genre) = songs.iter().find_map(|t| t.genre.clone()) {
            let by_genre = backend
                .mix(&Seed::Genre(genre.clone()), 5, &none)
                .expect("genre mix");
            assert!(!by_genre.is_empty());
            assert!(
                by_genre
                    .iter()
                    .all(|t| t.genre.as_deref() == Some(genre.as_str()))
            );
        }
        let like = backend
            .mix(&Seed::Track(Box::new(songs[0].clone())), 5, &none)
            .expect("like mix");
        assert!(like.iter().all(|t| t.id != songs[0].id));
        let artist = backend
            .mix(&Seed::Artist(songs[0].artist.clone()), 6, &none)
            .expect("artist mix");
        assert!(artist.iter().any(|t| t.artist == songs[0].artist));

        // Long playlists go to the server in several requests.
        if songs.len() > 120 {
            let all = backend
                .save_playlist(Some(&saved.id), "Canora test 2", &songs)
                .expect("save long");
            let back = backend.playlist_tracks(&all.id).expect("tracks");
            assert_eq!(ids(&back), ids(&songs));
        }

        backend.delete_playlist(&saved.id).expect("delete");
        let listed = backend.playlists().expect("playlists");
        assert!(!listed.iter().any(|p| p.id == saved.id), "still listed");

        // Hearts go to the server and come back from it.
        let song = songs[0].clone();
        let album = Album {
            id: song.album_id.clone(),
            source: song.source.clone(),
            ..Default::default()
        };
        let before = backend.liked().expect("favourites");
        let hearts = [
            Favourite::Track(Box::new(song.clone())),
            Favourite::Album(album.clone()),
        ];
        for on in [true, false] {
            for what in &hearts {
                backend.set_liked(what, on).expect("set a favourite");
            }
            let liked = backend.liked().expect("favourites");
            assert_eq!(liked.tracks.iter().any(|t| t.id == song.id), on);
            assert_eq!(liked.albums.iter().any(|a| a.id == album.id), on);
        }
        for what in &hearts {
            let was = match what {
                Favourite::Track(t) => before.tracks.iter().any(|x| x.id == t.id),
                Favourite::Album(a) => before.albums.iter().any(|x| x.id == a.id),
            };
            backend.set_liked(what, was).expect("restore a favourite");
        }
    }

    #[test]
    #[ignore]
    fn subsonic_lists() {
        let (Some(url), Some(user), Some(pw)) = (
            env("CANORA_TEST_SUBSONIC"),
            env("CANORA_TEST_USER"),
            env("CANORA_TEST_PASSWORD"),
        ) else {
            return;
        };
        let signed = sign_in(ServerKind::Subsonic, &url, &user, &pw, "d").expect("sign in");
        exercise_lists(Arc::new(subsonic::Subsonic::new(
            "s",
            &url,
            &user,
            &signed.secret,
        )));
    }

    #[test]
    #[ignore]
    fn jellyfin_lists() {
        let (Some(url), Some(user), Some(pw)) = (
            env("CANORA_TEST_JELLYFIN"),
            env("CANORA_TEST_USER"),
            env("CANORA_TEST_PASSWORD"),
        ) else {
            return;
        };
        let signed = sign_in(ServerKind::Jellyfin, &url, &user, &pw, "dev-1").expect("sign in");
        exercise_lists(Arc::new(jellyfin::Jellyfin::new(
            "j",
            &url,
            &signed.user_id,
            &signed.secret,
            "dev-1",
        )));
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
