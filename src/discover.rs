//! Suggestions from the library itself.
//!
//! Genres are often too coarse to tell music apart, so closeness comes from
//! who makes music with whom: every "feat." and every shared credit links
//! two artists. What was played, skipped and marked as a favourite says how
//! much each artist is liked; that liking spreads along the links to artists
//! not heard yet. Everything is computed on this computer.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::history::Record;
use crate::mix::{Candidate, Rng, choose_spread};
use crate::model::{Album, Track, fold};

/// The artists of a track, the main one first: the credited ones and the
/// guests named in the title.
pub fn people<'a>(artist: &'a str, title: &'a str) -> Vec<&'a str> {
    people_among(artist, title, &HashSet::new())
}

/// Like `people`, with the artists of the whole library to tell the band
/// "Lume & Ash" from two artists working together.
fn people_among<'a>(artist: &'a str, title: &'a str, known: &HashSet<String>) -> Vec<&'a str> {
    let mut out: Vec<&str> = Vec::new();
    let mut add = |name: &'a str| {
        let name = name.trim().trim_matches(['(', ')', '[', ']']).trim();
        // Stand-ins for a missing name say nothing about closeness.
        let nobody = ["", "unknown artist", "various artists"];
        if !nobody.iter().any(|n| name.eq_ignore_ascii_case(n))
            && !out.iter().any(|o| o.eq_ignore_ascii_case(name))
        {
            out.push(name);
        }
    };
    let (main, guests) = cut_guests(artist);
    split_names(main, false, known, &mut add);
    if let Some(g) = guests {
        split_names(g, true, known, &mut add);
    }
    if let (_, Some(g)) = cut_guests(title) {
        let end = g.find([')', ']']).unwrap_or(g.len());
        split_names(&g[..end], true, known, &mut add);
    }
    out
}

/// Splits "A feat. B" into "A" and "B".
fn cut_guests(text: &str) -> (&str, Option<&str>) {
    let bytes = text.as_bytes();
    for mark in ["feat.", "feat ", "ft.", "ft ", "featuring "] {
        let found = (0..bytes.len().saturating_sub(mark.len())).find(|&i| {
            bytes[i..i + mark.len()].eq_ignore_ascii_case(mark.as_bytes())
                && i > 0
                && matches!(bytes[i - 1], b' ' | b'(' | b'[')
        });
        if let Some(i) = found {
            return (&text[..i], Some(&text[i + mark.len()..]));
        }
    }
    (text, None)
}

/// Separates names at commas and semicolons; "Tyler, The Creator" stays one
/// name. What is joined by "&" is split when everyone in it is `known`, and
/// among guests unless it is known as a whole.
fn split_names<'a>(
    text: &'a str,
    guests: bool,
    known: &HashSet<String>,
    add: &mut impl FnMut(&'a str),
) {
    let mut joined = |name: &'a str| {
        let mut parts = name.split(" & ");
        if parts.clone().count() > 1
            && (parts.all(|p| known.contains(&fold(p.trim())))
                || (guests && !known.contains(&fold(name.trim()))))
        {
            name.split(" & ").for_each(&mut *add);
        } else {
            add(name);
        }
    };
    let mut start = 0;
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let length = match bytes[i] {
            b';' => 1,
            b',' if !text[i + 1..]
                .trim_start()
                .to_lowercase()
                .starts_with("the ") =>
            {
                1
            }
            _ => 0,
        };
        if length > 0 {
            joined(&text[start..i]);
            start = i + length;
            i = start;
        } else {
            i += 1;
        }
    }
    joined(&text[start..]);
}

/// Same song, whatever the release: remixes keep their name, guests and
/// remaster notes do not count.
fn song_key(artist: &str, title: &str) -> String {
    let (title, _) = cut_guests(title);
    format!(
        "{}\u{1}{}",
        fold(artist),
        fold(title.trim_end_matches(['(', '[', ' ']))
    )
}

/// Artists and how closely they work together.
#[derive(Default)]
pub struct Graph {
    ids: HashMap<String, u32>,
    /// Everyone credited as an artist, not only as a guest.
    known: HashSet<String>,
    names: Vec<String>,
    /// Tracks each one leads.
    leads: Vec<u32>,
    links: Vec<Vec<(u32, f32)>>,
    /// The artists of every song, in the order given.
    credits: Vec<Vec<u32>>,
}

impl Graph {
    /// From the artist and title of every song.
    pub fn new<'a>(songs: impl Iterator<Item = (&'a str, &'a str)> + Clone) -> Self {
        let mut g = Self::default();
        let mut last = "";
        for (artist, _) in songs.clone() {
            // Songs of an album follow each other.
            if artist != last {
                split_names(cut_guests(artist).0, false, &HashSet::new(), &mut |n| {
                    g.known.insert(fold(n.trim()));
                });
                last = artist;
            }
        }
        let mut seen: Vec<u32> = Vec::new();
        let mut together: HashMap<(u32, u32), f32> = HashMap::new();
        let mut same = HashSet::new();
        for (artist, title) in songs {
            let names = people_among(artist, title, &g.known);
            let who: Vec<u32> = names.into_iter().map(|n| g.intern(n)).collect();
            seen.resize(g.names.len(), 0);
            if let Some(&main) = who.first() {
                g.leads[main as usize] += 1;
            }
            // A single that is also on the album counts once.
            if who.len() < 2 || same.insert(crate::config::fnv(song_key(artist, title).as_bytes()))
            {
                for (i, &a) in who.iter().enumerate() {
                    seen[a as usize] += 1;
                    // Compilation credits with dozens of names link nobody.
                    for &b in who.iter().skip(i + 1).take(8) {
                        *together.entry((a.min(b), a.max(b))).or_default() += 1.0;
                    }
                }
            }
            g.credits.push(who);
        }
        g.links = vec![Vec::new(); g.names.len()];
        for ((a, b), n) in together {
            let size = (seen[a as usize] as f32 * seen[b as usize] as f32).sqrt();
            // One shared song is weaker evidence than five.
            let strength = n / (size + 2.0) * (n / (n + 1.0)) * 2.0;
            g.links[a as usize].push((b, strength));
            g.links[b as usize].push((a, strength));
        }
        for l in &mut g.links {
            l.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        }
        g
    }

    fn intern(&mut self, name: &str) -> u32 {
        let key = fold(name);
        if let Some(&id) = self.ids.get(&key) {
            return id;
        }
        let id = self.names.len() as u32;
        self.ids.insert(key, id);
        self.names.push(name.to_string());
        self.leads.push(0);
        id
    }

    pub fn find(&self, name: &str) -> Option<u32> {
        self.ids.get(&fold(name)).copied()
    }

    /// The artists of a track that may not be one of the songs.
    pub fn people(&self, artist: &str, title: &str) -> Vec<u32> {
        people_among(artist, title, &self.known)
            .into_iter()
            .filter_map(|n| self.find(n))
            .collect()
    }

    pub fn credits(&self, song: usize) -> &[u32] {
        self.credits.get(song).map_or(&[], |c| c)
    }

    /// How near every artist is to `from`: 1 for themselves, less for
    /// collaborators and less again for their collaborators.
    pub fn nearness(&self, from: &[u32]) -> Vec<f32> {
        let mut near = vec![0.0f32; self.names.len()];
        for &f in from {
            let links = &self.links[f as usize];
            let top = links.first().map_or(1.0, |l| l.1).max(1e-6);
            for &(b, s) in links {
                let direct = 0.35 + 0.45 * s / top;
                near[b as usize] = near[b as usize].max(direct);
                let next = &self.links[b as usize];
                let top = next.first().map_or(1.0, |l| l.1).max(1e-6);
                for &(c, s) in next.iter().take(24) {
                    near[c as usize] = near[c as usize].max(direct * 0.3 * s / top);
                }
            }
        }
        for &f in from {
            near[f as usize] = 1.0;
        }
        near
    }

    /// The artists nearest to `name`, without themselves.
    pub fn closest(&self, name: &str, count: usize) -> Vec<&str> {
        let from = self.people(name, "");
        let near = self.nearness(&from);
        let mut found: Vec<(u32, f32)> = near
            .into_iter()
            .enumerate()
            .map(|(a, n)| (a as u32, n))
            .filter(|(a, n)| *n > 0.0 && !from.contains(a))
            .collect();
        found.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        found
            .into_iter()
            .take(count)
            .map(|(a, _)| self.names[a as usize].as_str())
            .collect()
    }

    /// One step along the links: liking handed on to collaborators.
    fn spread(&self, taste: &[f32]) -> Vec<f32> {
        let mut out = vec![0.0f32; taste.len()];
        for (a, &liked) in taste.iter().enumerate() {
            if liked > 0.0 {
                for &(b, s) in &self.links[a] {
                    out[b as usize] += liked * s;
                }
            }
        }
        out
    }
}

/// A ready-made playlist of the day.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Mix {
    pub title: String,
    /// Who else is in it.
    pub detail: String,
    pub tracks: Vec<Track>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Suggested {
    pub track: Track,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewArtist {
    pub name: String,
    pub cover: Option<String>,
    pub reason: String,
}

/// Everything the Home page shows for one source.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Home {
    pub mixes: Vec<Mix>,
    /// Never played, but close to what is.
    pub fresh: Vec<Suggested>,
    pub artists: Vec<NewArtist>,
    /// "Because you listened to …" with albums by related artists.
    pub because: Vec<(String, Vec<Album>)>,
    /// Longer albums not played yet.
    pub albums: Vec<Album>,
    pub rediscover: Vec<Track>,
    pub added: Vec<Album>,
    /// A long personal mix for the endless "For you".
    pub pool: Vec<Track>,
    /// Too little was played so far to know the listener.
    pub learning: bool,
    /// Artists to choose from while learning, the most present first.
    pub known: Vec<String>,
}

pub struct Input<'a> {
    pub songs: &'a [Track],
    pub albums: &'a [Album],
    /// Plays and skips of every source, newest first.
    pub records: &'a [Record],
    pub liked: &'a HashSet<String>,
    /// Artists picked as favourites.
    pub artists: &'a [String],
    pub now: u64,
    /// The same seed gives the same page.
    pub seed: u64,
}

const DAY: u64 = 86_400;

/// Plays, skips and favourites boiled down to numbers per artist and song.
struct Taste<'a> {
    graph: Graph,
    /// Evidence per artist.
    heard: Vec<f32>,
    /// Evidence plus a little of what fills the library.
    liking: Vec<f32>,
    /// `liking` handed on along the links.
    reach: Vec<f32>,
    /// Share of each genre among what is liked, 1 for the top one.
    genres: HashMap<String, f32>,
    records: HashMap<&'a str, &'a Record>,
    evidence: f32,
}

impl<'a> Taste<'a> {
    fn new(input: &Input<'a>) -> Self {
        let graph = Graph::new(
            input
                .songs
                .iter()
                .map(|t| (t.artist.as_str(), t.title.as_str())),
        );
        let source = input.songs.first().map_or("", |t| t.source.as_str());
        let mut heard = vec![0.0f32; graph.names.len()];
        let mut genres: HashMap<String, f32> = HashMap::new();
        let mut evidence = 0.0;
        let mut note = |who: &[u32], genre: Option<&str>, weight: f32| {
            for (i, &p) in who.iter().enumerate() {
                heard[p as usize] += if i == 0 { weight } else { weight * 0.35 };
            }
            if let Some(g) = genre {
                *genres.entry(g.to_lowercase()).or_default() += weight.max(0.0);
            }
            evidence += weight.max(0.0);
        };
        // The same artists on another source count as well.
        for r in input.records {
            let weight = r.heat(input.now) - 0.7 * r.chill(input.now);
            let who = graph.people(&r.track.artist, &r.track.title);
            note(&who, r.track.genre.as_deref(), weight);
        }
        for name in input.artists {
            if let Some(a) = graph.find(name) {
                note(&[a], None, 4.0);
            }
        }
        for (i, t) in input.songs.iter().enumerate() {
            let mut weight = 0.0;
            if input.liked.contains(&t.id) {
                weight += 2.0;
            }
            if t.plays > 0 {
                // Counted by the server, maybe years ago.
                weight += 0.4 * (t.plays as f32).ln_1p();
            }
            if weight > 0.0 {
                note(graph.credits(i), t.genre.as_deref(), weight);
            }
        }
        // Before anything was played, an artist filling shelves is a hint.
        let total: f32 = graph.leads.iter().map(|&n| (n as f32).sqrt()).sum();
        let liking: Vec<f32> = heard
            .iter()
            .zip(&graph.leads)
            .map(|(h, &n)| h.max(0.0) + 6.0 * (n as f32).sqrt() / total.max(1.0))
            .collect();
        let near = graph.spread(&liking);
        let far = graph.spread(&near);
        let reach = liking
            .iter()
            .zip(near.iter().zip(&far))
            .map(|(l, (n, f))| l + 0.6 * n + 0.2 * f)
            .collect();
        if genres.values().sum::<f32>() < 5.0 {
            for t in input.songs {
                if let Some(g) = &t.genre {
                    *genres.entry(g.to_lowercase()).or_default() += 5.0 / input.songs.len() as f32;
                }
            }
        }
        let top = genres.values().copied().fold(1e-6, f32::max);
        for share in genres.values_mut() {
            *share = (*share / top).sqrt();
        }
        Self {
            graph,
            heard,
            liking,
            reach,
            genres,
            records: input
                .records
                .iter()
                .filter(|r| r.track.source == source)
                .map(|r| (r.track.id.as_str(), r))
                .collect(),
            evidence,
        }
    }

    fn plays(&self, t: &Track) -> u32 {
        self.records
            .get(t.id.as_str())
            .map_or(0, |r| r.plays)
            .max(t.plays)
    }

    /// Below 1 for songs that get skipped.
    fn patience(&self, t: &Track, now: u64) -> f32 {
        self.records.get(t.id.as_str()).map_or(1.0, |r| {
            1.0 / (1.0 + 3.0 * (r.chill(now) - 0.5 * r.heat(now)).max(0.0))
        })
    }

    /// How well song `i` fits the listener.
    fn fit(&self, i: usize, t: &Track) -> f32 {
        let who = self.graph.credits(i);
        let Some(&main) = who.first() else { return 0.0 };
        // An artist who gets skipped more than played stays away.
        if self.heard[main as usize] < -0.5 {
            return 0.0;
        }
        let guests: f32 = who[1..]
            .iter()
            .map(|&g| self.liking[g as usize])
            .fold(0.0, f32::max);
        let genre = t
            .genre
            .as_ref()
            .and_then(|g| self.genres.get(&g.to_lowercase()))
            .copied()
            .unwrap_or(0.3);
        (self.reach[main as usize] + 0.5 * guests).powf(0.7) * (0.25 + genre)
    }

    /// The artist already played that links best to `who`.
    fn bridge(&self, who: u32, not: &[u32]) -> Option<u32> {
        self.graph.links[who as usize]
            .iter()
            .filter(|(b, _)| self.heard[*b as usize] > 0.3 && *b != who && !not.contains(b))
            .max_by(|a, b| {
                (a.1 * self.liking[a.0 as usize]).total_cmp(&(b.1 * self.liking[b.0 as usize]))
            })
            .map(|l| l.0)
    }

    fn name(&self, id: u32) -> &str {
        &self.graph.names[id as usize]
    }
}

/// Draws songs by weight, at most `limit` per artist and no song twice.
fn draw(
    input: &Input,
    weights: Vec<(usize, f32)>,
    count: usize,
    limit: usize,
    rng: &mut Rng,
) -> Vec<usize> {
    let candidates: Vec<Candidate> = weights
        .iter()
        .map(|&(i, w)| Candidate {
            weight: f64::from(w),
            artist: main_artist(&input.songs[i]),
        })
        .collect();
    let mut songs = HashSet::new();
    choose_spread(&candidates, count + count / 3, limit, false, rng)
        .into_iter()
        .map(|k| weights[k].0)
        .filter(|&i| {
            songs.insert(song_key(
                main_artist(&input.songs[i]),
                &input.songs[i].title,
            ))
        })
        .take(count)
        .collect()
}

pub fn main_artist(t: &Track) -> &str {
    people(&t.artist, "").first().copied().unwrap_or("")
}

fn join(names: &[String]) -> String {
    names.join(", ")
}

/// The last tracks played from `source`, newest first.
pub fn recent(records: &[Record], source: &str, count: usize) -> Vec<Track> {
    let mut found: Vec<&Record> = records
        .iter()
        .filter(|r| r.track.source == source && r.last > 0)
        .collect();
    found.sort_by(|a, b| b.last.cmp(&a.last).then(a.track.id.cmp(&b.track.id)));
    found
        .into_iter()
        .take(count)
        .map(|r| r.track.clone())
        .collect()
}

/// What was played most these weeks.
pub fn on_repeat(records: &[Record], source: &str, now: u64, count: usize) -> Vec<Track> {
    let mut found: Vec<&Record> = records
        .iter()
        .filter(|r| r.track.source == source && r.plays >= 2 && r.heat(now) >= 1.0)
        .collect();
    found.sort_by(|a, b| b.heat(now).total_cmp(&a.heat(now)));
    found
        .into_iter()
        .take(count)
        .map(|r| r.track.clone())
        .collect()
}

pub fn home(input: &Input) -> Home {
    if input.songs.is_empty() {
        return Home::default();
    }
    let taste = Taste::new(input);
    let mut rng = Rng::seeded(input.seed);
    let fits: Vec<f32> = input
        .songs
        .iter()
        .enumerate()
        .map(|(i, t)| taste.fit(i, t) * taste.patience(t, input.now))
        .collect();
    let mut home = Home {
        learning: taste.evidence < 8.0,
        ..Default::default()
    };
    home.mixes = mixes(input, &taste, &fits, &mut rng);
    home.fresh = fresh(input, &taste, &fits, &mut rng);
    home.artists = new_artists(input, &taste, &mut rng);
    home.because = because(input, &taste, &mut rng);
    home.albums = unheard_albums(input, &taste, &mut rng);
    let shown: HashSet<&str> = home
        .because
        .iter()
        .flat_map(|(_, albums)| albums.iter().map(|a| a.id.as_str()))
        .collect();
    home.albums.retain(|a| !shown.contains(a.id.as_str()));

    if home.learning {
        let graph = &taste.graph;
        let mut by_size: Vec<usize> = (0..graph.names.len()).collect();
        by_size.sort_by_key(|&a| (std::cmp::Reverse(graph.leads[a]), a));
        home.known = by_size
            .into_iter()
            .filter(|&a| graph.leads[a] >= 2)
            .map(|a| graph.names[a].clone())
            .take(60)
            .collect();
    }

    // Liked once, not heard for a month.
    let old: Vec<(usize, f32)> = input
        .songs
        .iter()
        .enumerate()
        .filter_map(|(i, t)| {
            let record = taste.records.get(t.id.as_str());
            let last = record.map_or(0, |r| r.last);
            let plays = taste.plays(t) as f32;
            let liked = input.liked.contains(&t.id);
            let away = last + 30 * DAY < input.now;
            (away && (plays >= 2.0 || (liked && last > 0))).then(|| {
                (
                    i,
                    (plays + if liked { 4.0 } else { 0.0 }) * taste.patience(t, input.now),
                )
            })
        })
        .collect();
    home.rediscover = draw(input, old, 24, 3, &mut rng)
        .into_iter()
        .map(|i| input.songs[i].clone())
        .collect();

    let mut newest: HashMap<&str, u64> = HashMap::new();
    for t in input.songs {
        let at = newest.entry(t.album_id.as_str()).or_default();
        *at = (*at).max(t.added);
    }
    let mut added: Vec<(&Album, u64)> = input
        .albums
        .iter()
        .filter_map(|a| {
            newest
                .get(a.id.as_str())
                .filter(|n| **n > 0)
                .map(|n| (a, *n))
        })
        .collect();
    added.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.id.cmp(&b.0.id)));
    home.added = added.into_iter().take(24).map(|(a, _)| a.clone()).collect();

    // "For you": mostly what fits, a share of it new, nothing just played.
    let weights = input
        .songs
        .iter()
        .enumerate()
        .filter_map(|(i, t)| {
            let last = taste.records.get(t.id.as_str()).map_or(0, |r| r.last);
            let rest = if last == 0 {
                1.0
            } else {
                ((input.now.saturating_sub(last)) as f32 / (3 * DAY) as f32).min(1.6)
            };
            let liked = if input.liked.contains(&t.id) {
                2.0
            } else {
                1.0
            };
            let w = fits[i] * rest * liked;
            (w > 0.0).then_some((i, w))
        })
        .collect();
    home.pool = draw(input, weights, 240, 8, &mut rng)
        .into_iter()
        .map(|i| input.songs[i].clone())
        .collect();
    home
}

fn mixes(input: &Input, taste: &Taste, fits: &[f32], rng: &mut Rng) -> Vec<Mix> {
    const MIXES: usize = 6;
    const LENGTH: usize = 30;
    let graph = &taste.graph;
    // What an artist plays: the genre most of their songs carry.
    let mut genre_of: Vec<HashMap<&str, u32>> = vec![HashMap::new(); graph.names.len()];
    for (i, t) in input.songs.iter().enumerate() {
        if let (Some(&main), Some(g)) = (graph.credits(i).first(), &t.genre) {
            *genre_of[main as usize].entry(g.as_str()).or_default() += 1;
        }
    }
    let genre_of: Vec<Option<&str>> = genre_of
        .into_iter()
        .map(|g| {
            g.into_iter()
                .max_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(a.0)))
                .map(|(g, _)| g)
        })
        .collect();

    // Seeds that are liked but far apart, so the mixes differ.
    let mut score: Vec<f32> = (0..graph.names.len())
        .map(|a| {
            let enough = graph.leads[a] >= 4;
            let jitter = 0.5 + rng.unit() as f32;
            if enough {
                taste.liking[a] * jitter
            } else {
                0.0
            }
        })
        .collect();
    let mut out = Vec::new();
    let mut used: HashSet<usize> = HashSet::new();
    while out.len() < MIXES {
        let Some((seed, best)) = score
            .iter()
            .copied()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(&b.1))
        else {
            break;
        };
        if best <= 0.0 {
            break;
        }
        let near = graph.nearness(&[seed as u32]);
        let genre = genre_of[seed];
        for (a, s) in score.iter_mut().enumerate() {
            *s *= 1.0 - 0.85 * near[a];
            if genre.is_some() && genre_of[a] == genre {
                *s *= 0.6;
            }
        }
        score[seed] = 0.0;

        let weights: Vec<(usize, f32)> = input
            .songs
            .iter()
            .enumerate()
            .filter_map(|(i, t)| {
                let who = graph.credits(i);
                let &main = who.first()?;
                let guest = who[1..].contains(&(seed as u32));
                let mut w = near[main as usize].max(if guest { 0.8 } else { 0.0 });
                if w < 0.05 && genre.is_some() && t.genre.as_deref() == genre {
                    // Fills up around artists who work alone.
                    w = 0.01 + 0.02 * fits[i].min(1.0);
                }
                if used.contains(&i) {
                    w *= 0.1;
                }
                if input.liked.contains(&t.id) {
                    w *= 1.5;
                }
                w *= taste.patience(t, input.now);
                (w > 0.0).then_some((i, w))
            })
            .collect();
        let picked = draw(input, weights, LENGTH, 5, rng);
        if picked.len() < 10 {
            continue;
        }
        used.extend(&picked);
        let name = graph.names[seed].clone();
        let mut others: Vec<String> = Vec::new();
        for &i in &picked {
            let who = main_artist(&input.songs[i]);
            if !who.eq_ignore_ascii_case(&name) && !others.iter().any(|o| o == who) {
                others.push(who.to_string());
            }
        }
        // The best known names say most about a mix.
        others.sort_by_key(|o| {
            std::cmp::Reverse(graph.find(o).map_or(0, |a| graph.leads[a as usize]))
        });
        others.truncate(3);
        out.push(Mix {
            title: name,
            detail: if others.is_empty() {
                genre.unwrap_or("").to_string()
            } else {
                format!("With {}", join(&others))
            },
            tracks: picked.iter().map(|&i| input.songs[i].clone()).collect(),
        });
    }
    out
}

fn fresh(input: &Input, taste: &Taste, fits: &[f32], rng: &mut Rng) -> Vec<Suggested> {
    // Half from artists already played, half from others.
    let (mut near, mut far) = (Vec::new(), Vec::new());
    for (i, t) in input.songs.iter().enumerate() {
        if taste.plays(t) > 0 || input.liked.contains(&t.id) || fits[i] <= 0.0 {
            continue;
        }
        let Some(&main) = taste.graph.credits(i).first() else {
            continue;
        };
        if taste.heard[main as usize] > 0.3 {
            near.push((i, fits[i]));
        } else {
            far.push((i, fits[i]));
        }
    }
    let near = draw(input, near, 12, 2, rng);
    let far = draw(input, far, 24 - near.len(), 1, rng);
    let mut out = Vec::new();
    let (mut a, mut b) = (near.into_iter(), far.into_iter());
    loop {
        let (x, y) = (a.next(), b.next());
        if x.is_none() && y.is_none() {
            return out;
        }
        for i in [x, y].into_iter().flatten() {
            let t = &input.songs[i];
            let who = taste.graph.credits(i);
            let known = |p: &u32| taste.heard[*p as usize] > 0.3;
            let reason = if who.first().is_some_and(known) {
                format!("You like {}", taste.name(who[0]))
            } else if let Some(g) = who.iter().skip(1).find(|p| known(p)) {
                format!("With {}", taste.name(*g))
            } else {
                match who.first().and_then(|&m| taste.bridge(m, who)) {
                    Some(b) => format!("Works with {}", taste.name(b)),
                    None => t.genre.clone().unwrap_or_else(|| t.album.clone()),
                }
            };
            out.push(Suggested {
                track: t.clone(),
                reason,
            });
        }
    }
}

fn new_artists(input: &Input, taste: &Taste, rng: &mut Rng) -> Vec<NewArtist> {
    let graph = &taste.graph;
    let near = graph.spread(&taste.liking);
    let mut seen = HashSet::new();
    let mut found: Vec<(&Album, u32)> = Vec::new();
    for album in input.albums {
        // Only names with a page of their own.
        if let Some(a) = graph.find(&album.artist)
            && graph.leads[a as usize] >= 2
            && taste.heard[a as usize].abs() < 0.3
            && near[a as usize] > 0.0
            && seen.insert(a)
        {
            found.push((album, a));
        }
    }
    let candidates: Vec<Candidate> = found
        .iter()
        .map(|(album, a)| Candidate {
            // Those with much in the library are known by now.
            weight: f64::from(near[*a as usize] / (graph.leads[*a as usize] as f32).powf(0.3)),
            artist: &album.artist,
        })
        .collect();
    choose_spread(&candidates, 18, 1, false, rng)
        .into_iter()
        .map(|k| {
            let (album, a) = found[k];
            let mut links: Vec<(u32, f32)> = graph.links[a as usize]
                .iter()
                .map(|&(b, s)| (b, s * taste.liking[b as usize]))
                .collect();
            links.sort_by(|x, y| y.1.total_cmp(&x.1));
            let names: Vec<String> = links
                .iter()
                .take(2)
                .map(|(b, _)| taste.name(*b).to_string())
                .collect();
            NewArtist {
                name: album.artist.clone(),
                cover: album.cover.clone(),
                reason: format!("Works with {}", join(&names)),
            }
        })
        .collect()
}

fn because(input: &Input, taste: &Taste, rng: &mut Rng) -> Vec<(String, Vec<Album>)> {
    let graph = &taste.graph;
    let played: HashSet<&str> = taste
        .records
        .values()
        .filter(|r| r.plays > 0)
        .map(|r| r.track.album_id.as_str())
        .collect();
    let mut seeds: Vec<u32> = (0..graph.names.len() as u32)
        .filter(|&a| taste.heard[a as usize] >= 1.5 && !graph.links[a as usize].is_empty())
        .collect();
    seeds.sort_by(|&a, &b| taste.heard[b as usize].total_cmp(&taste.heard[a as usize]));
    // Not the same two every day.
    seeds.truncate(8);
    let mut out: Vec<(String, Vec<Album>)> = Vec::new();
    let mut used: HashSet<&str> = HashSet::new();
    while out.len() < 2 && !seeds.is_empty() {
        let seed = seeds.remove((rng.next() % seeds.len() as u64) as usize);
        let near = graph.nearness(&[seed]);
        let found: Vec<(&Album, f32)> = input
            .albums
            .iter()
            .filter(|a| !played.contains(a.id.as_str()) && !used.contains(a.id.as_str()))
            .filter_map(|a| {
                let who = graph.find(people(&a.artist, "").first()?)?;
                let w = near[who as usize];
                // Albums over singles; the artist's own are no news.
                let size = (a.track_count.min(12) as f32).sqrt();
                let own = if who == seed { 0.3 } else { 1.0 };
                (w > 0.1).then_some((a, w * w * size * own))
            })
            .collect();
        let candidates: Vec<Candidate> = found
            .iter()
            .map(|(a, w)| Candidate {
                weight: f64::from(*w),
                artist: &a.artist,
            })
            .collect();
        let picked = choose_spread(&candidates, 18, 2, false, rng);
        if picked.len() >= 4 {
            let albums: Vec<&Album> = picked.into_iter().map(|k| found[k].0).collect();
            used.extend(albums.iter().map(|a| a.id.as_str()));
            out.push((
                taste.name(seed).to_string(),
                albums.into_iter().cloned().collect(),
            ));
        }
    }
    out
}

fn unheard_albums(input: &Input, taste: &Taste, rng: &mut Rng) -> Vec<Album> {
    let played: HashSet<&str> = taste
        .records
        .values()
        .filter(|r| r.plays > 0)
        .map(|r| r.track.album_id.as_str())
        .chain(
            input
                .songs
                .iter()
                .filter(|t| t.plays > 0)
                .map(|t| t.album_id.as_str()),
        )
        .collect();
    let found: Vec<(&Album, f32)> = input
        .albums
        .iter()
        .filter(|a| a.track_count >= 6 && !played.contains(a.id.as_str()))
        .filter_map(|a| {
            let who = taste.graph.find(people(&a.artist, "").first()?)?;
            (taste.heard[who as usize] >= -0.5).then(|| (a, taste.reach[who as usize].powf(0.7)))
        })
        .collect();
    let candidates: Vec<Candidate> = found
        .iter()
        .map(|(a, w)| Candidate {
            weight: f64::from(*w),
            artist: &a.artist,
        })
        .collect();
    choose_spread(&candidates, 18, 1, false, rng)
        .into_iter()
        .map(|k| found[k].0.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 2000 * DAY;

    #[test]
    fn credits_are_taken_apart() {
        assert_eq!(people("A, B", "Song"), ["A", "B"]);
        assert_eq!(
            people("Tyler, The Creator", "Song (feat. C & D) [Remix]"),
            ["Tyler, The Creator", "C", "D"]
        );
        assert_eq!(people("A feat. B", "x"), ["A", "B"]);
        assert_eq!(people("Simon & Garfunkel", "x"), ["Simon & Garfunkel"]);
        // Words that merely contain the letters are left alone.
        assert_eq!(people("Kraft", "Left Alone"), ["Kraft"]);
        assert_eq!(people("A", "Song [ft. É, b]"), ["A", "É", "b"]);
        assert_eq!(people("A", "Song (feat. a)"), ["A"]);
        assert_eq!(people("", ""), Vec::<&str>::new());
        assert_eq!(people("Unknown artist", "Song (feat. B)"), ["B"]);
    }

    #[test]
    fn releases_of_a_song_share_a_key() {
        assert_eq!(song_key("A", "Song (feat. B)"), song_key("a", "Song"));
        assert_ne!(song_key("A", "Song (Remix)"), song_key("A", "Song"));
    }

    fn song(n: usize, artist: &str, title: &str, genre: &str) -> Track {
        Track {
            id: format!("{artist}-{n}"),
            source: "local".into(),
            title: format!("{title} {n}"),
            artist: artist.into(),
            album: format!("{artist} {}", n / 8),
            album_id: format!("{artist}/{}", n / 8),
            genre: Some(genre.into()),
            added: n as u64,
            ..Default::default()
        }
    }

    /// Two circles of artists who work together, in one genre.
    fn library() -> (Vec<Track>, Vec<Album>) {
        let mut songs = Vec::new();
        for circle in ["N", "S"] {
            for a in 0..5 {
                for n in 0..16 {
                    let mut t = song(n, &format!("{circle}{a}"), "Song", "Rap");
                    if n % 4 == 0 {
                        t.title = format!("Tune {n} (feat. {circle}{})", (a + 1 + n / 4) % 5);
                    }
                    songs.push(t);
                }
            }
        }
        let mut albums: Vec<Album> = Vec::new();
        for t in &songs {
            if !albums.iter().any(|a| a.id == t.album_id) {
                albums.push(Album {
                    id: t.album_id.clone(),
                    title: t.album.clone(),
                    artist: t.artist.clone(),
                    track_count: 8,
                    ..Default::default()
                });
            }
        }
        (songs, albums)
    }

    fn page(records: &[Record], liked: &HashSet<String>, seed: u64) -> Home {
        let (songs, albums) = library();
        home(&Input {
            songs: &songs,
            albums: &albums,
            records,
            liked,
            artists: &[],
            now: NOW,
            seed,
        })
    }

    #[test]
    fn bands_with_an_ampersand_are_told_from_two_artists() {
        let songs = [
            ("Lume & Ash", "One"),
            ("Nova", "Two (feat. Lume & Ash)"),
            ("Otis", "Three"),
            ("Nova & Otis", "Four"),
            ("Otis", "Five (feat. Mina & Teo)"),
        ];
        let g = Graph::new(songs.into_iter());
        let names = |i: usize| -> Vec<&str> {
            let credits = g.credits(i).iter();
            credits.map(|&a| g.names[a as usize].as_str()).collect()
        };
        assert_eq!(names(1), ["Nova", "Lume & Ash"]);
        assert_eq!(names(3), ["Nova", "Otis"]);
        assert_eq!(names(4), ["Otis", "Mina", "Teo"]);
    }

    #[test]
    fn nearness_follows_collaborations() {
        let (songs, _) = library();
        let g = Graph::new(songs.iter().map(|t| (t.artist.as_str(), t.title.as_str())));
        let near = g.nearness(&[g.find("n0").unwrap()]);
        assert_eq!(near[g.find("N0").unwrap() as usize], 1.0);
        assert!(near[g.find("N1").unwrap() as usize] > 0.3);
        assert_eq!(near[g.find("S1").unwrap() as usize], 0.0);
    }

    #[test]
    fn suggestions_stay_close_to_what_was_played() {
        let (songs, _) = library();
        let records: Vec<Record> = songs
            .iter()
            .filter(|t| t.artist == "N0")
            .take(6)
            .map(|t| Record::for_test(t.clone(), 4, NOW - DAY))
            .collect();
        let played: HashSet<&str> = records.iter().map(|r| r.track.id.as_str()).collect();
        let mut north = 0;
        let mut all = 0;
        for seed in 0..10 {
            let h = page(&records, &HashSet::new(), seed);
            assert!(!h.learning);
            for s in &h.fresh {
                assert!(!played.contains(s.track.id.as_str()), "already played");
                assert!(!s.reason.is_empty());
            }
            // Nine artists are all there are; those close by come first.
            for s in h.fresh.iter().filter(|s| s.track.artist != "N0").take(3) {
                all += 1;
                north += usize::from(s.track.artist.starts_with('N'));
            }
            assert!(h.artists.iter().all(|a| a.name != "N0"));
            assert_eq!(h.because[0].0, "N0");
            assert!(h.because[0].1.iter().all(|a| a.artist.starts_with('N')));
            assert!(h.rediscover.is_empty());
        }
        assert!(north * 10 > all * 6, "{north} of {all}");
    }

    #[test]
    fn skipped_artists_are_not_suggested() {
        let (songs, _) = library();
        let mut records = Vec::new();
        for t in songs.iter().filter(|t| t.artist == "S2").take(5) {
            let mut r = Record::for_test(t.clone(), 0, NOW);
            r.skip(NOW);
            records.push(r);
        }
        let h = page(&records, &HashSet::new(), 3);
        assert!(h.fresh.iter().all(|s| s.track.artist != "S2"));
        assert!(h.pool.iter().all(|t| t.artist != "S2"));
        assert!(h.albums.iter().all(|a| a.artist != "S2"));
    }

    #[test]
    fn a_new_listener_gets_suggestions_too() {
        let h = page(&[], &HashSet::new(), 1);
        assert!(h.learning);
        assert!(h.mixes.len() >= 2);
        assert!(!h.fresh.is_empty() && !h.pool.is_empty() && !h.albums.is_empty());
        assert!(h.because.is_empty() && !h.known.is_empty());
        assert!(h.mixes.iter().all(|m| m.tracks.len() >= 10));
        // No song twice within a mix.
        for m in &h.mixes {
            let ids: HashSet<&str> = m.tracks.iter().map(|t| t.id.as_str()).collect();
            assert_eq!(ids.len(), m.tracks.len());
        }
    }

    #[test]
    fn the_page_is_the_same_all_day() {
        let a = page(&[], &HashSet::new(), 9);
        let b = page(&[], &HashSet::new(), 9);
        assert_eq!(a.mixes, b.mixes);
        assert_eq!(a.fresh, b.fresh);
        assert_eq!(a.artists, b.artists);
        assert_eq!(a.pool, b.pool);
        assert_ne!(a.pool, page(&[], &HashSet::new(), 10).pool);
    }

    #[test]
    fn old_favourites_come_back() {
        let (songs, _) = library();
        let records = vec![Record::for_test(songs[0].clone(), 3, NOW - 60 * DAY)];
        let h = page(&records, &HashSet::new(), 2);
        assert_eq!(h.rediscover.len(), 1);
        assert!(on_repeat(&records, "local", NOW, 9).is_empty());
        assert_eq!(recent(&records, "local", 9).len(), 1);
        assert!(recent(&records, "other", 9).is_empty());
    }

    #[test]
    fn an_empty_library_is_fine() {
        let h = home(&Input {
            songs: &[],
            albums: &[],
            records: &[],
            liked: &HashSet::new(),
            artists: &[],
            now: NOW,
            seed: 1,
        });
        assert!(h.mixes.is_empty() && h.pool.is_empty());
    }
}
