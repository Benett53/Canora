# Changelog

## 0.7.0

Design
- The player floats as a glass bar over the page; the page fades out below it and at the upper edge.
- Covers stand without boxes. Background and accent follow the opened album, artist or playlist.
- Song lists show album and year as columns. Auto DJ tiles show covers of the genre or decade.
- Album pages list more albums by the artist. Settings use switches.

New
- Statistics: songs played, listening time, a chart of the last 30 days, top artists, songs, albums and genres, over all time or lately. Opened from Home or Settings; computed locally.
- Audio files, folders and `.m3u` playlists can be opened from the file manager or with `canora <file>...`, also from outside the library. On X11 they can be dropped onto the window.
- Initials at the edge of long lists of songs, albums and artists jump to a letter.
- Window size is remembered. New keys: Ctrl+↑/↓ volume, Ctrl+Q quit. Settings list all keys.
- Play with an empty queue starts a mix.

Performance
- Idle wakeups reduced from about 240 to 7 per second; the audio device is closed 15 seconds after playback stops.
- The library index loads in the background: 60,000 songs take about 30 % less processor time at start.

Security
- Audio files are checked before decoding. Damaged or crafted files no longer end the program.
- Updates are only installed if the signature names the offered version, and only loaded over HTTPS.
- Servers added with an `https` address are never contacted over `http`, even after a redirect.
- Updated dependencies with known vulnerabilities.

Fixed
- Names with accents are sorted with their base letter; artists are sorted without a leading "The".
- After a restart of the sound server the music went on without sound. It now continues where it was, or pauses there if no output returns.

## 0.6.0

- Playlists show save status, an Undo button for the last move or removal, and Retry after a failed edit.
- Added move-up and remove buttons to playlist rows and animated reordering. Reduce motion disables the animation.
- Playlist edits preserve newly appended tracks and stop if the original rows have changed.
- Jellyfin now loads favourites beyond the first 5,000 entries.
- Listening history writes are batched and flushed on exit and when cleared.

## 0.5.1

- Calmer look: tiles and rows are even surfaces that light up under the pointer, only the large pane of a page is glass. Backdrop and accent colours are less saturated.
- Covers are drawn from a version that fits their size; small ones no longer look jagged.
- Covers, text and headings share the same edges and gaps on every page. Cards on Home and Auto DJ fill the row.
- Daily mixes show one cover instead of four.
- Fixed: searching for an artist could show a collaboration as the profile instead of the artist.
- Fixed: the buttons on the Now playing page were not on one line.

## 0.5.0

- Search shows the matching artist as a profile with portrait, numbers, albums and buttons; further artists as tiles. Artist pages use the same profile, with related artists.
- Tiles, small tiles or a list for Songs, Albums and Artists, chosen with the buttons in the top right corner and remembered per page.
- Home, tiles and profiles drawn as glass panes over the blurred cover, with light that follows the pointer; even spacing and full rows at every window width.
- Long titles wrap to a second line on tiles; headings shrink instead of being cut off.
- Hearts on tiles can be clicked; artists can be played from their tile.
- Search results for albums are no longer limited to two rows.
- Fixed: selected filter and sort buttons were barely highlighted.
- Fixed: very bright covers made text hard to read.

## 0.4.0

- Home page with suggestions from the library: daily mixes, songs not heard yet, artists and albums to try, rediscover, on repeat, recently played and added. Based on plays, skips, favourites and collaborations; computed locally.
- Favourites for tracks and albums, synced with Subsonic and Jellyfin; favourite artists.
- Automatic playlists filled by rules.
- Select several tracks with Ctrl or Shift, then play, queue, add to a playlist, favourite or remove them together.
- Queue can be reordered by dragging.
- Equal loudness through ReplayGain, or by measuring local files without it.
- Crossfade (2–12 s) and sleep timer.
- Related artists on artist pages; artist mixes follow collaborations instead of the genre alone.
- Visible buttons on track rows, albums and artists for the queue, playlists and the menu; right-click menus everywhere.
- Fixed: missing years for MP3 files with an ID3v2.3 recording date that includes the month.
- Fixed: several genres in one tag were shown as one.

## 0.3.0

- Playlists: create, rename, delete, reorder by dragging, add tracks, albums or the queue. Local playlists are `.m3u8` files; Subsonic and Jellyfin playlists are kept on the server.
- Songs view with all tracks of a source, sortable by title, artist, album, year or date added, with a filter.
- Auto DJ: keeps the queue going from the whole library, a genre, a decade, an artist or a track, without repeats and with artists spread out.

## 0.2.0

- 10-band equalizer with presets.
- Synced and plain lyrics from `.lrc` files, tags, OpenSubsonic and Jellyfin.
- Search tolerates typos and accents; genre and decade filters, browsing by genre.
- Audio details (format, bit depth, sample rate, bitrate) in Now playing and a track details window.
- Accent colour can be fixed instead of taken from the cover; option to reduce motion.
- Animated transitions: pages, cover changes, queue panel, buttons, play/pause.
- Unplayable tracks are skipped; clearer network and file error messages.

## 0.1.0

- First release.
