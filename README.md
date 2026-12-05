# Canora

Music player for Linux. Plays local files and music from Navidrome and other Subsonic servers, and from Jellyfin.

![Albums](docs/albums.png)

| Now playing | Album |
|---|---|
| ![Now playing](docs/now-playing.png) | ![Album](docs/album.png) |
| **Lyrics** | **Equalizer** |
| ![Lyrics](docs/lyrics.png) | ![Equalizer](docs/equalizer.png) |
| **Playlist** | **Auto DJ** |
| ![Playlist](docs/playlist.png) | ![Auto DJ](docs/auto-dj.png) |

## Features

| | |
|---|---|
| Sources | Local folders, Subsonic API (Navidrome, Gonic, Airsonic, Ampache, LMS), Jellyfin |
| Formats | FLAC, MP3, AAC/M4A, ALAC, Ogg Vorbis, WAV, AIFF |
| Playback | Gapless, queue saved between sessions, shuffle, repeat, server-side transcoding (MP3 320/160 kbit/s), unplayable tracks are skipped |
| Equalizer | 10 bands (31 Hz – 16 kHz), presets, soft clipping instead of distortion |
| Lyrics | Synced and plain: `.lrc` files next to the music, lyrics tags, OpenSubsonic (Navidrome) and Jellyfin |
| Playlists | Create, rename, reorder, delete; local playlists as `.m3u8`, server playlists on Subsonic and Jellyfin (10.9 or newer for editing) |
| Songs | All tracks of a source, sorted by title, artist, album, year or date added, with a filter |
| Auto DJ | Fills the queue from the whole library, a genre, a decade, an artist or a track; no repeats, artists spread out |
| Search | Typo-tolerant, ignores accents; filter by genre and decade, browse by genre |
| Details | Format, bit depth, sample rate, bitrate, genre, MusicBrainz recording id |
| Desktop | MPRIS (media keys, Plasma widgets), single instance, `--toggle` / `--next` / `--previous` |
| Library | Parallel, incremental scan; covers from tags or folder images, cached on disk |
| Servers | Play counts / scrobbling, track search on the server |

The window takes its background and accent colour from the cover of the playing track; a fixed accent colour can be chosen instead. Transitions are animated and can be reduced in the settings.

## Install

Download `canora-linux-x86_64.tar.gz` from the [latest release](https://github.com/Benett53/Canora/releases/latest), then:

```sh
tar xzf canora-linux-x86_64.tar.gz
cd Canora
./install.sh            # into ~/.local, or: sudo ./install.sh --system
```

Running `install.sh` from a newer release updates an existing installation; settings are kept. Canora can also update itself from Settings → About (signed releases only).

Uninstall with `~/.local/share/canora/uninstall.sh` (add `--purge` to also remove settings, logins and cache).

Requires glibc 2.35 or newer, Vulkan or OpenGL, and PipeWire or PulseAudio (through ALSA).

## Security

- Server logins are stored in the Secret Service (KWallet, GNOME Keyring, KeePassXC); without one, in a file only the user can read.
- Subsonic: salted token authentication, the password is never sent. Jellyfin: only the access token is kept, sent in a header, never in a URL.
- TLS through rustls with the system trust store; invalid certificates are rejected. A warning is shown for unencrypted addresses outside the local network.
- Response sizes and image dimensions are limited. Local covers and files are only read when they are part of the scanned library.
- Updates are verified with a minisign signature before installing.

## Keys

Space play/pause · ← → seek 10 s · Ctrl+← → previous/next · Ctrl+F search · L lyrics · Alt+← back · Esc close

## Build

```sh
cargo build --release
```

Build dependencies on Debian/Ubuntu: `pkg-config libasound2-dev libxkbcommon-dev libwayland-dev libx11-dev libxcursor-dev libxrandr-dev libxi-dev libgl1-mesa-dev`.

## License

MIT. Bundled fonts: IBM Plex and JetBrains Mono, SIL Open Font License (see `assets/fonts`).

Parts of this project were created with AI assistance.
