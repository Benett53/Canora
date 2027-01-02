# Canora

Music player for Linux. Plays local files and music from Navidrome and other Subsonic servers, and from Jellyfin.

![Home](docs/home.png)

| Albums | Albums as a list |
|---|---|
| ![Albums](docs/albums.png) | ![Albums as a list](docs/albums-list.png) |
| **Search** | **Artists, small tiles** |
| ![Search](docs/search.png) | ![Artists](docs/artists.png) |
| **Now playing** | **Album** |
| ![Now playing](docs/now-playing.png) | ![Album](docs/album.png) |
| **Lyrics** | **Equalizer** |
| ![Lyrics](docs/lyrics.png) | ![Equalizer](docs/equalizer.png) |
| **Playlist** | **Auto DJ** |
| ![Playlist](docs/playlist.png) | ![Auto DJ](docs/auto-dj.png) |
| **Automatic playlist** | **Statistics** |
| ![Automatic playlist](docs/automatic-playlist.png) | ![Statistics](docs/statistics.png) |

## Features

| | |
|---|---|
| Sources | Local folders, Subsonic API (Navidrome, Gonic, Airsonic, Ampache, LMS), Jellyfin |
| Formats | FLAC, MP3, AAC/M4A, ALAC, Ogg Vorbis, WAV, AIFF |
| Home | Daily mixes, songs not heard yet, artists and albums to try, each with the reason it is suggested; recently played, on repeat, rediscover, recently added |
| Favourites | Tracks and albums, synced with Subsonic and Jellyfin; artists locally |
| Playback | Gapless or crossfade (2–12 s), equal loudness (ReplayGain, otherwise measured for local files), sleep timer, queue reordered by dragging and saved between sessions, shuffle, repeat, server-side transcoding (MP3 320/160 kbit/s), unplayable tracks are skipped |
| Equalizer | 10 bands (31 Hz – 16 kHz), presets, soft clipping instead of distortion |
| Lyrics | Synced and plain: `.lrc` files next to the music, lyrics tags, OpenSubsonic (Navidrome) and Jellyfin |
| Playlists | Create, rename, reorder and delete. Undo a move or removal and retry failed edits. Local playlists as `.m3u8`, server playlists on Subsonic and Jellyfin (10.9 or newer for editing) |
| Automatic playlists | Filled by rules: genre, artist, years, date added, how often played, favourites |
| Selection | Several tracks at once with Ctrl or Shift: play, queue, add to a playlist, favourite |
| Songs | All tracks of a source, sorted by title, artist, album, year or date added, with a filter |
| Auto DJ | Fills the queue from the whole library, a genre, a decade, an artist or a track; no repeats, artists spread out |
| Views | Songs, albums and artists as tiles, small tiles or a list |
| Search | Typo-tolerant, ignores accents; artists with profile, albums and songs; filter by genre and decade, browse by genre |
| Statistics | Songs played, listening time, the last 30 days, top artists, songs, albums and genres; computed locally |
| Files | Opens audio files, folders and `.m3u` playlists from the file manager or the command line, also from outside the library |
| Details | Format, bit depth, sample rate, bitrate, genre, MusicBrainz recording id |
| Desktop | MPRIS (media keys, Plasma widgets), single instance, `canora <file>...`, `--toggle` / `--next` / `--previous` |
| Library | Parallel, incremental scan; initials to jump through long lists; covers from tags or folder images, cached on disk |
| Servers | Play counts / scrobbling, track search on the server |

The window takes its background and accent colour from the cover of the opened album, artist or playlist, otherwise of the playing track; a fixed accent colour can be chosen instead. Transitions are animated and can be reduced in the settings.

## Suggestions

Suggestions come only from the music in the library and are computed on the computer; no recommendation service is contacted. They are based on:

- what was played and skipped, with recent listening counting more,
- favourites, and artists picked on the Home page,
- which artists work together, taken from "feat." and shared credits,
- genres, and play counts kept by the server.

The history, which the statistics use as well, is stored in `~/.local/state/canora/history.json`. It can be cleared or turned off in the settings.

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
- TLS through rustls with the system trust store; invalid certificates are rejected, and a server added with `https` is never contacted without it. A warning is shown for unencrypted addresses outside the local network.
- Response sizes and image dimensions are limited. Local files are only read if they are regular audio files; their structure is checked before decoding, and a decoder error does not end the program.
- Updates are verified with a minisign signature that has to name the offered version.

## Keys

Space play/pause · ← → seek 10 s · Ctrl+← → previous/next · Ctrl+↑ ↓ volume · Ctrl+F search · L lyrics · Ctrl/Shift+click select · Alt+← back · Esc close · Ctrl+Q quit

## Build

```sh
cargo build --release
```

Build dependencies on Debian/Ubuntu: `pkg-config libasound2-dev libxkbcommon-dev libwayland-dev libx11-dev libxcursor-dev libxrandr-dev libxi-dev libgl1-mesa-dev`.

## License

MIT. Bundled fonts: IBM Plex and JetBrains Mono, SIL Open Font License (see `assets/fonts`).

Parts of this project were created with AI assistance.
