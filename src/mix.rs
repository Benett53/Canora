//! Auto DJ: what to play next when nobody picked it.
//!
//! A seed says what the music should be like. Sources turn it into
//! candidates with weights; [`choose`] draws from them so the queue neither
//! repeats itself nor sticks to one artist.

use std::collections::HashSet;

use crate::model::Track;

#[derive(Debug, Clone, PartialEq)]
pub enum Seed {
    /// Anything in the library.
    Everything,
    Genre(String),
    /// First year of a decade, such as 1990.
    Decade(u32),
    /// The artist, mixed with others of the same genres.
    Artist(String),
    /// Music like this track.
    Track(Box<Track>),
}

impl Seed {
    /// "Rock", "1990s", "Like Opening".
    pub fn label(&self) -> String {
        match self {
            Seed::Everything => "Whole library".into(),
            Seed::Genre(g) => g.clone(),
            Seed::Decade(d) => format!("{d}s"),
            Seed::Artist(a) => a.clone(),
            Seed::Track(t) => format!("Like “{}”", t.title),
        }
    }
}

/// Small, fast and good enough to shuffle music (splitmix64).
pub struct Rng(u64);

impl Rng {
    pub fn new() -> Self {
        Self(u64::from_le_bytes(crate::config::random_bytes()))
    }

    /// The same numbers every time, for picks that hold for a day.
    pub fn seeded(seed: u64) -> Self {
        Self(seed)
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in (0, 1].
    pub fn unit(&mut self) -> f64 {
        ((self.next() >> 11) as f64 + 1.0) / (1u64 << 53) as f64
    }
}

/// Something that could be played, with how much it should be.
pub struct Candidate<'a> {
    pub weight: f64,
    pub artist: &'a str,
}

/// Up to `count` positions of `candidates`, drawn by weight without
/// repeats. The same artist does not play twice in a row, and no artist
/// takes more than a third of a batch, as long as there is enough else.
pub fn choose(candidates: &[Candidate<'_>], count: usize, rng: &mut Rng) -> Vec<usize> {
    choose_spread(candidates, count, (count / 3).max(2), true, rng)
}

/// [`choose`] with at most `limit` per artist. With `fill` the limit gives
/// way when there is not enough else.
pub fn choose_spread(
    candidates: &[Candidate<'_>],
    count: usize,
    limit: usize,
    fill: bool,
    rng: &mut Rng,
) -> Vec<usize> {
    if count == 0 {
        return Vec::new();
    }
    // Weighted sampling without replacement: the largest u^(1/w) win.
    let mut keyed: Vec<(f64, usize)> = candidates
        .iter()
        .enumerate()
        .filter(|(_, c)| c.weight > 0.0)
        .map(|(i, c)| (rng.unit().ln() / c.weight, i))
        .collect();
    let pool = if fill {
        (count * 6).max(24).min(keyed.len())
    } else {
        keyed.len()
    };
    if pool < keyed.len() {
        keyed.select_nth_unstable_by(pool, |a, b| b.0.total_cmp(&a.0));
        keyed.truncate(pool);
    }
    keyed.sort_by(|a, b| b.0.total_cmp(&a.0));

    let mut chosen = Vec::with_capacity(count);
    let mut taken = vec![false; keyed.len()];
    let mut per_artist: std::collections::HashMap<String, usize> = Default::default();
    let mut last: Option<String> = None;
    // Again from the top for those that only came too soon after themselves.
    for strict in [true, true, true, !fill] {
        for (n, &(_, i)) in keyed.iter().enumerate() {
            if chosen.len() == count {
                break;
            }
            if taken[n] {
                continue;
            }
            let artist = candidates[i].artist.to_lowercase();
            if strict {
                let repeat = last.as_deref() == Some(artist.as_str());
                let crowded = per_artist.get(&artist).copied().unwrap_or(0) >= limit;
                if repeat || crowded {
                    continue;
                }
            }
            taken[n] = true;
            *per_artist.entry(artist.clone()).or_default() += 1;
            last = Some(artist);
            chosen.push(i);
        }
    }
    chosen
}

/// [`choose`] for tracks a server sent; drops what is in `avoid`.
pub fn choose_tracks(
    tracks: Vec<Track>,
    weight: impl Fn(&Track) -> f64,
    count: usize,
    avoid: &HashSet<String>,
    rng: &mut Rng,
) -> Vec<Track> {
    let mut seen = HashSet::new();
    let tracks: Vec<Track> = tracks
        .into_iter()
        .filter(|t| !avoid.contains(&t.id) && seen.insert(t.id.clone()))
        .collect();
    let candidates: Vec<Candidate> = tracks
        .iter()
        .map(|t| Candidate {
            weight: weight(t),
            artist: &t.artist,
        })
        .collect();
    let picked = choose(&candidates, count, rng);
    let mut slots: Vec<Option<Track>> = tracks.into_iter().map(Some).collect();
    picked.into_iter().filter_map(|i| slots[i].take()).collect()
}

/// How well a track fits a "like this" seed: same genre counts most, the
/// same artist a little (a radio, not an artist shuffle), a similar era
/// a bit. `0.0` means it does not fit.
pub fn likeness(seed: &Track, id: &str, artist: &str, genre: Option<&str>, year: u32) -> f64 {
    if id == seed.id {
        return 0.0;
    }
    let same_genre = match (&seed.genre, genre) {
        (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
        _ => false,
    };
    let theirs = crate::discover::people(artist, "");
    let same_artist = crate::discover::people(&seed.artist, &seed.title)
        .iter()
        .any(|a| theirs.iter().any(|b| a.eq_ignore_ascii_case(b)));
    let near = seed.year > 0 && year > 0 && seed.year.abs_diff(year) <= 6;
    let mut weight = 0.0;
    if same_genre {
        weight += 3.0;
    }
    if same_artist {
        weight += 1.5;
    }
    if weight > 0.0 && near {
        weight += 1.0;
    }
    // Without a genre to go by, the era and artist decide.
    if seed.genre.is_none() && near {
        weight += 0.5;
    }
    weight
}

/// [`likeness`] of a whole track.
pub fn like(seed: &Track, track: &Track) -> f64 {
    likeness(
        seed,
        &track.id,
        &track.artist,
        track.genre.as_deref(),
        track.year,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str, artist: &str, genre: &str, year: u32) -> Track {
        Track {
            id: id.into(),
            artist: artist.into(),
            genre: Some(genre.into()),
            year,
            ..Default::default()
        }
    }

    #[test]
    fn choice_has_no_repeats_and_spreads_artists() {
        let mut rng = Rng::seeded(7);
        let artists = ["A", "A", "A", "A", "A", "A", "B", "C", "D", "E"];
        let candidates: Vec<Candidate> = artists
            .iter()
            .map(|a| Candidate {
                weight: 1.0,
                artist: a,
            })
            .collect();
        let picked = choose(&candidates, 6, &mut rng);
        assert_eq!(picked.len(), 6);
        let unique: HashSet<_> = picked.iter().collect();
        assert_eq!(unique.len(), 6);
        for pair in picked.windows(2) {
            assert!(
                !(artists[pair[0]] == "A" && artists[pair[1]] == "A"),
                "same artist twice in a row"
            );
        }
        assert!(picked.iter().filter(|&&i| artists[i] == "A").count() <= 2);
    }

    #[test]
    fn choice_fills_up_when_only_one_artist_is_left() {
        let mut rng = Rng::seeded(3);
        let candidates: Vec<Candidate> = (0..5)
            .map(|_| Candidate {
                weight: 1.0,
                artist: "Solo",
            })
            .collect();
        assert_eq!(choose(&candidates, 4, &mut rng).len(), 4);
        assert!(choose(&candidates, 0, &mut rng).is_empty());
    }

    #[test]
    fn heavier_candidates_come_up_more_often() {
        let mut rng = Rng::seeded(11);
        let candidates = [
            Candidate {
                weight: 9.0,
                artist: "x",
            },
            Candidate {
                weight: 1.0,
                artist: "y",
            },
        ];
        let first_heavy = (0..400)
            .filter(|_| choose(&candidates, 1, &mut rng) == vec![0])
            .count();
        assert!(first_heavy > 300, "{first_heavy}");
    }

    #[test]
    fn likeness_prefers_the_genre() {
        let seed = track("s", "A", "Jazz", 1960);
        assert_eq!(like(&seed, &seed), 0.0);
        let same_genre = like(&seed, &track("1", "B", "Jazz", 1962));
        let same_artist = like(&seed, &track("2", "A", "Pop", 1990));
        let neither = like(&seed, &track("3", "C", "Metal", 1962));
        assert!(same_genre > same_artist);
        assert!(same_artist > 0.0);
        assert_eq!(neither, 0.0);
    }

    #[test]
    fn avoided_tracks_are_not_chosen() {
        let mut rng = Rng::seeded(5);
        let tracks = vec![track("1", "A", "x", 0), track("2", "B", "x", 0)];
        let avoid: HashSet<String> = ["1".to_string()].into();
        let picked = choose_tracks(tracks, |_| 1.0, 5, &avoid, &mut rng);
        assert_eq!(picked.len(), 1);
        assert_eq!(picked[0].id, "2");
    }
}
