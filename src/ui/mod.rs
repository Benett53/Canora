//! The window: state, background jobs and the actions views trigger.

mod cards;
mod glass;
mod home;
mod icons;
mod lists;
mod picks;
mod settings;
mod stats;
mod theme;
mod views;
mod widgets;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use egui::{Color32, Key, ViewportCommand};

use crate::config::{Config, ServerConfig, ServerKind};
use crate::covers::Covers;
use crate::eq::EqShared;
use crate::history::History;
use crate::library::LocalLibrary;
use crate::mix::Seed;
use crate::model::{
    Album, Artist, LOCAL_SOURCE, Liked, Lyrics, Matcher, Playlist, Track, artists_of, sort_key,
};
use crate::player::{self, Command, PlayState, Snapshot};
use crate::smart::Smart;
use crate::source::{Favourite, Registry};
use crate::{remote, secrets, update};

pub use theme::install_fonts;

pub enum Load<T> {
    Idle,
    Loading,
    Ready(T),
    Failed(String),
}

impl<T> Load<T> {
    fn ready(&self) -> Option<&T> {
        match self {
            Load::Ready(v) => Some(v),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    Local,
    Server(ServerKind),
}

pub struct SourceState {
    pub id: String,
    pub name: String,
    pub kind: SourceKind,
    pub albums: Load<Arc<Vec<Album>>>,
    pub artists: Arc<Vec<Artist>>,
    /// Genres by number of albums, most common first.
    pub genres: Arc<Vec<(String, usize)>>,
    pub decades: Arc<Vec<u32>>,
    /// A few covers for each genre, in lower case, and decade, as "1990s".
    pub faces: Arc<HashMap<String, Vec<String>>>,
    /// Where each initial starts among the artists.
    pub initials: cards::Initials,
}

#[derive(Clone, PartialEq)]
pub enum View {
    Home,
    Favourites,
    /// A mix of the day or another list from Home.
    Mix(picks::MixPage),
    /// An automatic playlist, by id.
    Smart(String),
    Albums,
    Artists,
    Artist(String),
    Album(Album),
    Songs,
    Playlist(Playlist),
    AutoDj,
    Search,
    NowPlaying,
    Settings,
    /// What was played, in numbers.
    Stats,
}

/// Orders of the song list.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SongSort {
    Title,
    Artist,
    Album,
    Year,
    Added,
}

/// What goes into a playlist.
#[derive(Clone)]
pub enum Pick {
    Tracks(Vec<Track>),
    Album(Album),
    /// Every album of an artist in the current source.
    Artist(String),
    Albums(Vec<Album>),
    Queue,
}

/// A change to a playlist made on its page.
#[derive(Clone)]
pub enum Edit {
    Rename(String),
    Remove(usize),
    RemoveAll(Vec<usize>),
    Move(usize, usize),
    Restore(Arc<Vec<Track>>),
}

impl Edit {
    fn apply(&self, tracks: &mut Vec<Track>) -> bool {
        match *self {
            Self::Restore(ref original) => tracks.clone_from(original),
            Self::Remove(i) if i < tracks.len() => {
                tracks.remove(i);
            }
            Self::RemoveAll(ref rows) => {
                let mut i = 0;
                tracks.retain(|_| {
                    i += 1;
                    !rows.contains(&(i - 1))
                });
            }
            Self::Move(from, to) if from < tracks.len() && from != to => {
                let track = tracks.remove(from);
                tracks.insert(to.min(tracks.len()), track);
            }
            _ => return false,
        }
        true
    }

    fn on_latest(&self, shown: &[Track], latest: Vec<Track>) -> Result<Vec<Track>, String> {
        self.apply_checked(shown, latest, false)
    }

    fn apply_checked(
        &self,
        shown: &[Track],
        mut latest: Vec<Track>,
        retry: bool,
    ) -> Result<Vec<Track>, String> {
        // A server can apply an undo and lose its response. Do not insert
        // the restored entries a second time on retry.
        if retry
            && let Self::Restore(original) = self
            && original.len() > shown.len()
            && latest.len() >= original.len()
            && original.iter().zip(&latest).all(|(a, b)| a.id == b.id)
        {
            return Ok(latest);
        }
        // Appends do not change row positions. Other changes can invalidate
        // indices, especially when the same song appears more than once.
        if latest.len() < shown.len() || shown.iter().zip(&latest).any(|(a, b)| a.id != b.id) {
            return Err("the playlist changed elsewhere. Reload and try again".into());
        }
        let appended = latest.split_off(shown.len());
        self.apply(&mut latest);
        latest.extend(appended);
        Ok(latest)
    }
}

/// Keep the exact pre-edit order, including repeated tracks. Undo and retry
/// both pass through the same conflict check as a normal edit.
struct PlaylistChange {
    before: Arc<Vec<Track>>,
    edit: Edit,
    started: Instant,
    error: Option<String>,
}

impl PlaylistChange {
    fn message(&self) -> String {
        if let Some(error) = &self.error {
            return format!("Could not save: {error}");
        }
        match &self.edit {
            Edit::Move(i, _) => format!("“{}” moved", self.before[*i].title),
            Edit::Remove(i) => format!("“{}” removed", self.before[*i].title),
            Edit::RemoveAll(rows) => format!("{} tracks removed", rows.len()),
            Edit::Restore(_) => "Change undone".into(),
            Edit::Rename(_) => unreachable!(),
        }
    }

    fn next(&self) -> (Arc<Vec<Track>>, Edit) {
        if self.error.is_some() {
            return (self.before.clone(), self.edit.clone());
        }
        let mut after = self.before.as_ref().clone();
        self.edit.apply(&mut after);
        (Arc::new(after), Edit::Restore(self.before.clone()))
    }

    fn previous_row(&self, row: usize) -> usize {
        match &self.edit {
            Edit::Move(from, to) if row == *to => *from,
            Edit::Move(from, to) if (*from..*to).contains(&row) => row + 1,
            Edit::Move(from, to) if row > *to && row <= *from => row - 1,
            Edit::Remove(at) if row >= *at => row + 1,
            _ => row,
        }
    }
}

#[derive(Default)]
struct PendingPlaylist {
    writes: usize,
    renaming: bool,
}

/// A small window waiting for an answer.
pub enum Dialog {
    NewPlaylist {
        source: String,
        pick: Pick,
        name: String,
    },
    Rename {
        playlist: Playlist,
        name: String,
    },
    Delete(Playlist),
    /// The rules of an automatic playlist; new while the id is empty.
    Smart(Box<Smart>),
}

/// The Auto DJ keeps the queue going with music like its seed.
pub struct Dj {
    pub seed: Seed,
    pub source: String,
    busy: bool,
    /// Asks in a row that brought nothing new.
    empty: u32,
    /// Recently added, so they do not come back soon.
    history: VecDeque<String>,
    /// Everything fitting has played once: repeats are allowed now.
    relaxed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Sort {
    Artist,
    Title,
    Year,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Intent {
    Play,
    Shuffle,
    Next,
    Append,
}

/// Something a view asks for; applied after drawing.
pub enum Action {
    Navigate(View),
    Back,
    SelectSource(usize),
    PlayAlbum(Album, Intent),
    PlayArtist(String, Intent),
    PlayTracks(Vec<Track>, usize),
    Queue(Vec<Track>, Intent),
    Player(Command),
    ToggleQueue,
    ToggleLyrics,
    RetryAlbums(usize),
    Details(Track),
    /// The album page of a track.
    GoToAlbum(Track),
    /// Add to a playlist; `None` asks for a new one's name first.
    AddToPlaylist(Option<Playlist>, Pick),
    CreatePlaylist(String, String, Pick),
    EditPlaylist(Playlist, Edit),
    UndoOrRetry(Playlist),
    DeletePlaylist(Playlist),
    PlayPlaylist(Playlist, Intent),
    Ask(Dialog),
    StartDj(Seed),
    StopDj,
    Like(Favourite, bool),
    LikeArtist(String, bool),
    LikeSelected,
    RemoveSelected,
    ClearSelection,
    /// Songs picked for the listener, right away.
    PlayForYou,
    /// Different suggestions for today.
    NewHome,
    SaveSmart(Box<Smart>),
    DeleteSmart(String),
    Sleep(Option<player::Sleep>),
}

enum Job {
    Albums {
        source: String,
        result: Result<Vec<Album>, String>,
    },
    Tracks {
        source: String,
        album: String,
        result: Result<Vec<Track>, String>,
        intent: Option<Intent>,
    },
    ArtistTracks {
        tracks: Vec<Track>,
        intent: Intent,
    },
    Search {
        source: String,
        query: String,
        result: Result<Vec<Track>, String>,
    },
    Scanned(usize),
    Opened {
        tracks: Vec<Track>,
        /// Files that cannot be played.
        refused: usize,
    },
    SignedIn(Result<ServerConfig, String>),
    Folder(Option<PathBuf>),
    Lyrics {
        key: (String, String),
        result: Result<Option<Lyrics>, String>,
    },
    Songs {
        source: String,
        result: Result<Vec<Track>, String>,
    },
    Playlists {
        source: String,
        result: Result<Vec<Playlist>, String>,
    },
    PlaylistTracks {
        source: String,
        id: String,
        result: Result<Vec<Track>, String>,
        intent: Option<Intent>,
    },
    PlaylistSaved {
        source: String,
        previous: Option<String>,
        result: Result<(Playlist, Vec<Track>), String>,
        note: Option<String>,
        open: bool,
    },
    PlaylistDeleted {
        source: String,
        id: String,
        name: String,
        result: Result<(), String>,
    },
    Mix {
        generation: u64,
        start: bool,
        result: Result<Vec<Track>, String>,
    },
    Liked {
        source: String,
        result: Result<Liked, String>,
    },
    LikeSaved {
        what: Favourite,
        on: bool,
        result: Result<(), String>,
    },
    Home {
        source: String,
        result: Result<picks::Stored, String>,
    },
    Smart {
        source: String,
        id: String,
        result: Result<Vec<Track>, String>,
    },
}

type Op = Box<dyn FnOnce() -> Job + Send>;

/// Source index, order and identity of the album list a sorted copy was made from.
pub type SortKey = (usize, Sort, usize);

pub struct SearchState {
    /// Query and source the results belong to.
    pub sent: (String, String),
    pub tracks: Load<Vec<Track>>,
    pub changed: Instant,
    pub genre: Option<String>,
    pub decade: Option<u32>,
    /// Albums and artists for the current query and filters.
    pub found: Option<(FoundKey, Found)>,
}

/// Query, source, album list identity, genre and decade.
pub type FoundKey = (String, usize, usize, Option<String>, Option<u32>);
/// Matching albums and artists.
pub type Found = (Arc<Vec<Album>>, Arc<Vec<Artist>>);

impl SearchState {
    pub fn filtered(&self) -> bool {
        self.genre.is_some() || self.decade.is_some()
    }

    pub fn keeps(&self, genre: Option<&str>, year: u32) -> bool {
        let genre_ok = match &self.genre {
            Some(want) => genre.is_some_and(|g| g.eq_ignore_ascii_case(want)),
            None => true,
        };
        let decade_ok = match self.decade {
            Some(d) => year / 10 * 10 == d,
            None => true,
        };
        genre_ok && decade_ok
    }
}

#[derive(Default)]
pub struct ServerForm {
    pub kind: Option<ServerKind>,
    pub name: String,
    pub url: String,
    pub username: String,
    pub password: String,
    pub busy: bool,
    pub error: Option<String>,
}

pub struct App {
    pub config: Config,
    registry: Registry,
    local: Arc<LocalLibrary>,
    player: player::Handle,
    pub snap: Snapshot,
    pub covers: Covers,
    pub sources: Vec<SourceState>,
    pub source: usize,
    pub view: View,
    back: Vec<View>,
    pub query: String,
    pub search: SearchState,
    pub tracks: HashMap<(String, String), Load<Arc<Vec<Track>>>>,
    jobs_tx: Sender<Job>,
    jobs_rx: Receiver<Job>,
    pub scan: Option<Arc<AtomicUsize>>,
    toast: Option<(String, Instant, bool)>,
    pub form: ServerForm,
    pub folder_input: String,
    pub updater: update::Updater,
    pub accent: Color32,
    applied_accent: Color32,
    pub sort: Sort,
    /// Albums of the current source in the current order.
    pub sorted: Option<(SortKey, Arc<Vec<Album>>, cards::Initials)>,
    pub queue_open: bool,
    pub seek_drag: Option<f32>,
    seen_error: u64,
    seen_raise: u64,
    /// Settings changed and not yet written.
    dirty: Option<Instant>,
    pub focus_search: bool,
    pub picker: Option<&'static str>,
    instance_rx: Receiver<crate::instance::Request>,
    ctx: egui::Context,
    pub eq: Arc<EqShared>,
    /// When the page last changed, for its entrance.
    pub view_since: Instant,
    /// The playing track and when it became the playing one.
    pub track_key: Option<(String, String)>,
    pub track_since: Instant,
    /// The room's backdrop and the one fading out behind it.
    pub backdrop: Option<egui::TextureHandle>,
    pub backdrop_prev: Option<(egui::TextureHandle, Instant)>,
    pub lyrics: HashMap<(String, String), Load<Option<Arc<Lyrics>>>>,
    pub details: Option<Track>,
    /// Every song of a source, for the song list.
    pub songs: HashMap<String, Load<Arc<Vec<Track>>>>,
    pub song_sort: SongSort,
    pub song_filter: String,
    /// Positions into the song list in the shown order, and what made it.
    pub song_order: Option<(lists::OrderKey, Arc<Vec<u32>>, cards::Initials)>,
    pub playlists: HashMap<String, Load<Arc<Vec<Playlist>>>>,
    pub playlist_tracks: HashMap<(String, String), Load<Arc<Vec<Track>>>>,
    /// Playlist changes run one after another on their own thread, so two
    /// quick additions cannot overwrite each other.
    pending_playlists: HashMap<(String, String), PendingPlaylist>,
    playlist_changes: HashMap<(String, String), PlaylistChange>,
    ops: Sender<Op>,
    pub dj: Option<Dj>,
    dj_generation: u64,
    pub dialog: Option<Dialog>,
    /// A playlist row being dragged: its position.
    pub dragging: Option<usize>,
    /// The same for the queue.
    pub queue_drag: Option<usize>,
    history: Arc<History>,
    pub liked: HashMap<String, Load<picks::LikedSet>>,
    /// Favourites shows albums instead of songs.
    pub liked_albums: bool,
    pub home: HashMap<String, Load<Arc<picks::Stored>>>,
    home_busy: HashSet<String>,
    lately: Option<picks::Lately>,
    stats: Option<picks::ShownStats>,
    /// The statistics rank by the last weeks instead of all time.
    pub stats_lately: bool,
    /// First item shown on each shelf of Home.
    pub shelves: HashMap<String, usize>,
    pub smart: Vec<Smart>,
    pub smart_tracks: picks::SmartTracks,
    pub selection: picks::Selection,
    /// Artists close to the one whose page is open.
    pub related: (String, Vec<String>),
}

impl App {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        config: Config,
        registry: Registry,
        local: Arc<LocalLibrary>,
        player: player::Handle,
        eq: Arc<EqShared>,
        history: Arc<History>,
        instance_rx: Receiver<crate::instance::Request>,
    ) -> Self {
        let ctx = cc.egui_ctx.clone();
        install_fonts(&ctx);
        widgets::set_calm(config.reduce_motion);
        let accent = if config.accent_from_cover {
            theme::DEFAULT_ACCENT
        } else {
            let [r, g, b] = config.accent;
            Color32::from_rgb(r, g, b)
        };
        theme::apply(&ctx, accent);

        let wake_ctx = ctx.clone();
        let covers = Covers::new(registry.clone(), move || wake_ctx.request_repaint());
        let (jobs_tx, jobs_rx) = mpsc::channel();
        let update_ctx = ctx.clone();
        let updater =
            update::Updater::new(config.check_updates, config.last_update_check, move || {
                update_ctx.request_repaint()
            });

        let picker = ["kdialog", "zenity"].into_iter().find(|tool| {
            std::env::var_os("PATH").is_some_and(|paths| {
                std::env::split_paths(&paths).any(|dir| dir.join(tool).is_file())
            })
        });

        let (ops, ops_rx) = mpsc::channel::<Op>();
        {
            let tx = jobs_tx.clone();
            let ctx = ctx.clone();
            let _ = std::thread::Builder::new()
                .name("canora-playlists".into())
                .spawn(move || {
                    while let Ok(op) = ops_rx.recv() {
                        // One that fails badly must not take the rest along.
                        if let Ok(job) = crate::decode::guarded(|| Ok(op())) {
                            let _ = tx.send(job);
                        }
                        ctx.request_repaint();
                    }
                });
        }
        let mut app = Self {
            registry,
            local,
            player,
            snap: Snapshot::default(),
            covers,
            sources: Vec::new(),
            source: 0,
            view: View::Home,
            back: Vec::new(),
            query: String::new(),
            search: SearchState {
                sent: Default::default(),
                tracks: Load::Idle,
                changed: Instant::now(),
                genre: None,
                decade: None,
                found: None,
            },
            tracks: HashMap::new(),
            jobs_tx,
            jobs_rx,
            scan: None,
            toast: None,
            form: ServerForm::default(),
            folder_input: String::new(),
            updater,
            accent,
            applied_accent: accent,
            sort: Sort::Artist,
            sorted: None,
            queue_open: false,
            seek_drag: None,
            seen_error: 0,
            seen_raise: 0,
            dirty: None,
            focus_search: false,
            picker,
            instance_rx,
            ctx,
            config,
            eq,
            view_since: Instant::now(),
            track_key: None,
            track_since: Instant::now(),
            backdrop: None,
            backdrop_prev: None,
            lyrics: HashMap::new(),
            details: None,
            songs: HashMap::new(),
            song_sort: SongSort::Added,
            song_filter: String::new(),
            song_order: None,
            playlists: HashMap::new(),
            playlist_tracks: HashMap::new(),
            pending_playlists: HashMap::new(),
            playlist_changes: HashMap::new(),
            ops,
            dj: None,
            dj_generation: 0,
            dialog: None,
            dragging: None,
            queue_drag: None,
            history,
            liked: HashMap::new(),
            liked_albums: false,
            home: HashMap::new(),
            home_busy: HashSet::new(),
            lately: None,
            stats: None,
            stats_lately: false,
            shelves: HashMap::new(),
            smart: picks::load_smart(),
            smart_tracks: HashMap::new(),
            selection: Default::default(),
            related: Default::default(),
        };
        app.build_sources();
        app.rescan();
        app
    }

    fn wake(&self) -> impl Fn() + Send + 'static {
        let ctx = self.ctx.clone();
        move || ctx.request_repaint()
    }

    fn spawn(&self, work: impl FnOnce() -> Job + Send + 'static) {
        let tx = self.jobs_tx.clone();
        let wake = self.wake();
        std::thread::spawn(move || {
            let _ = tx.send(work());
            wake();
        });
    }

    fn run_op(&self, op: impl FnOnce() -> Job + Send + 'static) {
        let _ = self.ops.send(Box::new(op));
    }

    fn build_sources(&mut self) {
        self.sources.clear();
        self.sources.push(SourceState {
            id: LOCAL_SOURCE.into(),
            name: "Local files".into(),
            kind: SourceKind::Local,
            albums: Load::Idle,
            artists: Arc::default(),
            genres: Arc::default(),
            decades: Arc::default(),
            faces: Arc::default(),
            initials: Arc::default(),
        });
        for server in self.config.servers.clone() {
            self.add_source(&server);
        }
        self.source = self
            .sources
            .iter()
            .position(|s| s.id == self.config.source)
            .unwrap_or(0);
        for i in 0..self.sources.len() {
            self.load_albums(i);
        }
    }

    fn add_source(&mut self, server: &ServerConfig) {
        let albums = match remote::connect(server, &self.config) {
            Ok(backend) => {
                self.registry.insert(&server.id, backend);
                Load::Idle
            }
            Err(e) => Load::Failed(e),
        };
        self.sources.push(SourceState {
            id: server.id.clone(),
            name: server.name.clone(),
            kind: SourceKind::Server(server.kind),
            albums,
            artists: Arc::default(),
            genres: Arc::default(),
            decades: Arc::default(),
            faces: Arc::default(),
            initials: Arc::default(),
        });
    }

    fn load_albums(&mut self, index: usize) {
        let Some(source) = self.sources.get_mut(index) else {
            return;
        };
        let Some(backend) = self.registry.get(&source.id) else {
            return;
        };
        if matches!(source.albums, Load::Failed(_))
            || matches!(source.albums, Load::Idle)
            || source.kind == SourceKind::Local
        {
            if !matches!(source.albums, Load::Ready(_)) {
                source.albums = Load::Loading;
            }
            let id = source.id.clone();
            self.spawn(move || Job::Albums {
                result: backend.albums(),
                source: id,
            });
        }
        self.load_playlists(index);
        self.load_liked(index);
    }

    pub fn load_playlists(&mut self, index: usize) {
        let Some(source) = self.sources.get(index) else {
            return;
        };
        let Some(backend) = self.registry.get(&source.id) else {
            return;
        };
        let id = source.id.clone();
        if !matches!(self.playlists.get(&id), Some(Load::Ready(_))) {
            self.playlists.insert(id.clone(), Load::Loading);
        }
        self.run_op(move || Job::Playlists {
            result: backend.playlists(),
            source: id,
        });
    }

    fn reload_playlists_of(&mut self, source: &str) {
        if let Some(i) = self.sources.iter().position(|s| s.id == source) {
            self.load_playlists(i);
        }
    }

    /// Playlists of `source` that can be changed.
    pub fn editable_playlists(&self, source: &str) -> Vec<Playlist> {
        match self.playlists.get(source) {
            Some(Load::Ready(list)) => list.iter().filter(|p| p.editable).cloned().collect(),
            _ => Vec::new(),
        }
    }

    /// The song list of the current source, loaded on first need.
    pub fn current_songs(&mut self) -> Option<&Load<Arc<Vec<Track>>>> {
        let source = self.current_source().id.clone();
        if !self.songs.contains_key(&source) {
            let backend = self.registry.get(&source)?;
            self.songs.insert(source.clone(), Load::Loading);
            let id = source.clone();
            self.spawn(move || Job::Songs {
                result: backend.songs(),
                source: id,
            });
        }
        self.songs.get(&source)
    }

    fn request_playlist(&mut self, playlist: &Playlist, intent: Option<Intent>) {
        let key = (playlist.source.clone(), playlist.id.clone());
        if let (Some(intent), Some(Load::Ready(tracks))) = (intent, self.playlist_tracks.get(&key))
        {
            let tracks = tracks.as_ref().clone();
            self.queue_tracks(tracks, intent);
            return;
        }
        let Some(backend) = self.registry.get(&playlist.source) else {
            self.notify("This source is not connected.".into(), true);
            return;
        };
        if !matches!(self.playlist_tracks.get(&key), Some(Load::Ready(_))) {
            self.playlist_tracks.insert(key.clone(), Load::Loading);
        }
        let (source, id) = key;
        self.run_op(move || Job::PlaylistTracks {
            result: backend.playlist_tracks(&id),
            source,
            id,
            intent,
        });
    }

    pub fn rescan(&mut self) {
        if self.scan.is_some() {
            return;
        }
        let counter = Arc::new(AtomicUsize::new(0));
        self.scan = Some(counter.clone());
        let local = self.local.clone();
        let folders = self.config.music_folders.clone();
        let wake = self.wake();
        self.spawn(move || {
            let progress = move |n: usize| {
                counter.store(n, Ordering::Relaxed);
                wake();
            };
            Job::Scanned(local.rescan(&folders, &progress))
        });
    }

    pub fn current_source(&self) -> &SourceState {
        &self.sources[self.source.min(self.sources.len() - 1)]
    }

    pub fn save_config(&mut self) {
        self.config.source = self.current_source().id.clone();
        if let Err(e) = self.config.save() {
            self.notify(format!("Settings could not be saved: {e}"), true);
        }
    }

    pub fn notify(&mut self, message: String, error: bool) {
        self.toast = Some((message, Instant::now(), error));
    }

    pub fn send(&self, command: Command) {
        self.player.send(command);
    }

    fn navigate(&mut self, view: View) {
        if self.view == View::Songs && view != View::Songs {
            self.forget_local_songs();
        }
        if self.view != view {
            self.selection = Default::default();
            self.view_since = Instant::now();
            let previous = std::mem::replace(&mut self.view, view);
            self.back.push(previous);
            if self.back.len() > 40 {
                self.back.remove(0);
            }
        }
        if let View::Album(album) = &self.view {
            let album = album.clone();
            self.request_tracks(&album, None);
        }
        if let View::Playlist(playlist) = &self.view {
            let playlist = playlist.clone();
            self.request_playlist(&playlist, None);
        }
        self.arrived();
    }

    /// What a page needs when it opens, also on the way back to it.
    fn arrived(&mut self) {
        match self.view.clone() {
            View::Home => self.check_home(),
            View::Smart(id) => self.request_smart(&id),
            View::Artist(name) if self.related.0 != name => {
                let names = self
                    .registry
                    .get(&self.current_source().id)
                    .map(|b| b.related(&name))
                    .unwrap_or_default();
                self.related = (name, names);
            }
            _ => {}
        }
    }

    /// The local song list is quick to make again; holding every track of
    /// a large library while another page is open is not worth it.
    fn forget_local_songs(&mut self) {
        if self.songs.remove(LOCAL_SOURCE).is_some() {
            self.song_order = None;
            crate::library::release_memory();
        }
    }

    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    fn request_tracks(&mut self, album: &Album, intent: Option<Intent>) {
        let key = (album.source.clone(), album.id.clone());
        match self.tracks.get(&key) {
            Some(Load::Ready(tracks)) => {
                if let Some(intent) = intent {
                    let tracks = tracks.as_ref().clone();
                    self.queue_tracks(tracks, intent);
                }
                return;
            }
            Some(Load::Loading) if intent.is_none() => return,
            _ => {}
        }
        let Some(backend) = self.registry.get(&album.source) else {
            self.notify("This source is not connected.".into(), true);
            return;
        };
        self.tracks.insert(key, Load::Loading);
        let (source, id) = (album.source.clone(), album.id.clone());
        self.spawn(move || Job::Tracks {
            result: backend.album_tracks(&id),
            source,
            album: id,
            intent,
        });
    }

    fn queue_tracks(&mut self, tracks: Vec<Track>, intent: Intent) {
        if tracks.is_empty() {
            return;
        }
        match intent {
            Intent::Play => self.send(Command::SetQueue { tracks, start: 0 }),
            Intent::Shuffle => {
                self.send(Command::Shuffle(true));
                let start = (crate::config::fnv(&crate::config::random_bytes::<8>())
                    % tracks.len() as u64) as usize;
                self.send(Command::SetQueue { tracks, start });
            }
            Intent::Next => {
                let n = tracks.len();
                self.send(Command::PlayNext(tracks));
                self.notify(format!("{n} {} will play next", plural(n, "track")), false);
            }
            Intent::Append => {
                let n = tracks.len();
                self.send(Command::Append(tracks));
                self.notify(
                    format!("{n} {} added to the queue", plural(n, "track")),
                    false,
                );
            }
        }
    }

    fn apply(&mut self, action: Action) {
        // Choosing what plays ends the Auto DJ; adding to the queue does not.
        let replaces_queue = match &action {
            Action::PlayAlbum(_, i)
            | Action::PlayArtist(_, i)
            | Action::Queue(_, i)
            | Action::PlayPlaylist(_, i) => matches!(i, Intent::Play | Intent::Shuffle),
            Action::PlayTracks(..) | Action::PlayForYou | Action::Player(Command::Clear) => true,
            _ => false,
        };
        if replaces_queue && self.dj.is_some() {
            self.dj = None;
            self.dj_generation += 1;
        }
        match action {
            Action::Navigate(view) => {
                if view == View::Search {
                    self.focus_search = true;
                }
                self.navigate(view)
            }
            Action::Back => {
                if let Some(view) = self.back.pop() {
                    if self.view == View::Songs && view != View::Songs {
                        self.forget_local_songs();
                    }
                    self.view = view;
                    self.view_since = Instant::now();
                    self.selection = Default::default();
                    self.arrived();
                }
            }
            Action::SelectSource(index) => {
                if index < self.sources.len() {
                    if index != self.source {
                        self.view_since = Instant::now();
                        self.search.genre = None;
                        self.search.decade = None;
                    }
                    self.source = index;
                    self.save_config();
                    if !matches!(self.sources[index].albums, Load::Ready(_) | Load::Loading) {
                        self.load_albums(index);
                    }
                    if !matches!(
                        self.view,
                        View::Home
                            | View::Favourites
                            | View::Smart(_)
                            | View::Albums
                            | View::Artists
                            | View::Search
                            | View::Songs
                            | View::AutoDj
                            | View::Stats
                    ) {
                        self.navigate(View::Home);
                    }
                    self.selection = Default::default();
                    self.related = Default::default();
                    self.arrived();
                }
            }
            Action::PlayAlbum(album, intent) => self.request_tracks(&album, Some(intent)),
            Action::PlayArtist(name, intent) => self.play_artist(name, intent),
            Action::PlayTracks(tracks, start) => self.send(Command::SetQueue { tracks, start }),
            Action::Queue(tracks, intent) => self.queue_tracks(tracks, intent),
            // Nothing to play yet: pick something.
            Action::Player(Command::Toggle) if self.snap.queue.is_empty() => {
                let tracks = self.for_you();
                if tracks.is_empty() {
                    self.apply(Action::StartDj(Seed::Everything));
                } else {
                    self.queue_tracks(tracks, Intent::Play);
                }
            }
            Action::Player(command) => self.send(command),
            Action::ToggleQueue => self.queue_open = !self.queue_open,
            Action::ToggleLyrics => {
                self.config.show_lyrics = !self.config.show_lyrics;
                self.dirty.get_or_insert_with(Instant::now);
                if self.view != View::NowPlaying {
                    self.config.show_lyrics = true;
                    self.navigate(View::NowPlaying);
                }
            }
            Action::Details(track) => self.details = Some(track),
            Action::GoToAlbum(track) => {
                let album = self
                    .sources
                    .iter()
                    .find(|s| s.id == track.source)
                    .and_then(|s| s.albums.ready())
                    .and_then(|all| all.iter().find(|a| a.id == track.album_id).cloned());
                match album {
                    Some(album) => self.navigate(View::Album(album)),
                    None => self.notify("This album is not in the library.".into(), true),
                }
            }
            Action::RetryAlbums(index) => {
                if let Some(source) = self.sources.get_mut(index) {
                    source.albums = Load::Idle;
                }
                if let Some(id) = self.sources.get(index).map(|s| s.id.clone()) {
                    self.songs.remove(&id);
                }
                self.reconnect(index);
                self.load_albums(index);
            }
            Action::AddToPlaylist(target, pick) => {
                let pick = self.resolve_pick(pick);
                let source = match &pick {
                    Pick::Album(a) => a.source.clone(),
                    Pick::Tracks(t) => t
                        .first()
                        .map(|t| t.source.clone())
                        .unwrap_or_else(|| self.current_source().id.clone()),
                    Pick::Albums(a) => a
                        .first()
                        .map(|a| a.source.clone())
                        .unwrap_or_else(|| self.current_source().id.clone()),
                    Pick::Artist(_) | Pick::Queue => self.current_source().id.clone(),
                };
                match target {
                    Some(playlist) => self.add_to_playlist(playlist, pick),
                    None => {
                        self.dialog = Some(Dialog::NewPlaylist {
                            source,
                            pick,
                            name: String::new(),
                        })
                    }
                }
            }
            Action::CreatePlaylist(source, name, pick) => self.create_playlist(source, name, pick),
            Action::EditPlaylist(playlist, edit) => self.edit_playlist(playlist, edit, None),
            Action::UndoOrRetry(playlist) => {
                let key = (playlist.source.clone(), playlist.id.clone());
                if !self.pending_playlists.contains_key(&key)
                    && let Some(change) = self.playlist_changes.get(&key)
                {
                    let (before, edit) = change.next();
                    self.edit_playlist(playlist, edit, Some(before));
                }
            }
            Action::DeletePlaylist(playlist) => self.delete_playlist(playlist),
            Action::PlayPlaylist(playlist, intent) => {
                self.request_playlist(&playlist, Some(intent))
            }
            Action::Ask(dialog) => self.dialog = Some(dialog),
            Action::StartDj(seed) => self.start_dj(seed),
            Action::StopDj => {
                if self.dj.take().is_some() {
                    self.dj_generation += 1;
                    self.notify("Auto DJ stopped".into(), false);
                }
            }
            Action::Like(what, on) => self.like(what, on),
            Action::LikeArtist(name, on) => self.like_artist(&name, on),
            Action::LikeSelected => self.like_selected(),
            Action::RemoveSelected => self.remove_selected(),
            Action::ClearSelection => self.selection = Default::default(),
            Action::PlayForYou => {
                let tracks = self.for_you();
                self.queue_tracks(tracks, Intent::Play);
            }
            Action::NewHome => self.make_home(true),
            Action::SaveSmart(smart) => self.save_smart(*smart),
            Action::DeleteSmart(id) => self.delete_smart(&id),
            Action::Sleep(sleep) => self.set_sleep(sleep),
        }
    }

    /// Albums of an artist in the current source.
    fn albums_by(&self, name: &str) -> Vec<Album> {
        self.current_source()
            .albums
            .ready()
            .map(|all| {
                all.iter()
                    .filter(|a| a.artist.eq_ignore_ascii_case(name))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Replaces what only the window knows: an artist by their albums, the
    /// queue by its tracks from one source, the playing track's.
    fn resolve_pick(&mut self, pick: Pick) -> Pick {
        match pick {
            Pick::Queue => {}
            Pick::Artist(name) => return Pick::Albums(self.albums_by(&name)),
            other => return other,
        }
        let Some(source) = self
            .snap
            .current()
            .or(self.snap.queue.first())
            .map(|t| t.source.clone())
        else {
            return Pick::Tracks(Vec::new());
        };
        let tracks: Vec<Track> = self
            .snap
            .queue
            .iter()
            .filter(|t| t.source == source)
            .cloned()
            .collect();
        if tracks.len() < self.snap.queue.len() {
            self.notify(
                "Only tracks from one source fit in a playlist; the others were left out.".into(),
                false,
            );
        }
        Pick::Tracks(tracks)
    }

    fn create_playlist(&mut self, source: String, name: String, pick: Pick) {
        let name = name.trim().to_string();
        if name.is_empty() {
            return;
        }
        let Some(backend) = self.registry.get(&source) else {
            self.notify("This source is not connected.".into(), true);
            return;
        };
        let open = matches!(&pick, Pick::Tracks(t) if t.is_empty());
        let note = format!("Created “{name}”");
        self.run_op(move || {
            let result = pick_tracks(&*backend, pick).and_then(|tracks| {
                let playlist = backend.save_playlist(None, &name, &tracks)?;
                Ok((playlist, tracks))
            });
            Job::PlaylistSaved {
                source,
                previous: None,
                result,
                note: Some(note),
                open,
            }
        });
    }

    fn begin_playlist_write(&mut self, playlist: &Playlist, rename: bool) -> bool {
        let pending = self
            .pending_playlists
            .entry((playlist.source.clone(), playlist.id.clone()))
            .or_default();
        if pending.renaming {
            self.notify("Wait for the playlist rename to finish.".into(), true);
            return false;
        }
        self.playlist_changes
            .remove(&(playlist.source.clone(), playlist.id.clone()));
        pending.writes += 1;
        pending.renaming = rename;
        true
    }

    fn add_to_playlist(&mut self, playlist: Playlist, pick: Pick) {
        let Some(backend) = self.registry.get(&playlist.source) else {
            self.notify("This source is not connected.".into(), true);
            return;
        };
        if !self.begin_playlist_write(&playlist, false) {
            return;
        }
        let source = playlist.source.clone();
        self.run_op(move || {
            let mut note = None;
            let result = pick_tracks(&*backend, pick).and_then(|new| {
                // Read fresh: the playlist may have changed on the server.
                let mut tracks = backend.playlist_tracks(&playlist.id)?;
                let present: HashSet<String> = tracks.iter().map(|t| t.id.clone()).collect();
                let new: Vec<Track> = new
                    .into_iter()
                    .filter(|t| t.source == playlist.source && !present.contains(&t.id))
                    .collect();
                note = Some(if new.is_empty() {
                    format!("Already in “{}”", playlist.name)
                } else {
                    format!(
                        "{} {} added to “{}”",
                        new.len(),
                        plural(new.len(), "track"),
                        playlist.name
                    )
                });
                if new.is_empty() {
                    return Ok((playlist.clone(), tracks));
                }
                tracks.extend(new);
                let saved = backend.save_playlist(Some(&playlist.id), &playlist.name, &tracks)?;
                Ok((saved, tracks))
            });
            Job::PlaylistSaved {
                source,
                previous: Some(playlist.id.clone()),
                result,
                note,
                open: false,
            }
        });
    }

    fn edit_playlist(&mut self, playlist: Playlist, edit: Edit, base: Option<Arc<Vec<Track>>>) {
        let Some(backend) = self.registry.get(&playlist.source) else {
            return;
        };
        let key = (playlist.source.clone(), playlist.id.clone());
        let retry = base.is_some()
            && self
                .playlist_changes
                .get(&key)
                .is_some_and(|c| c.error.is_some());
        let shown = match &edit {
            Edit::Rename(name) => {
                if name.trim().is_empty() || name.trim() == playlist.name {
                    return;
                }
                None
            }
            _ => {
                let Some(current) =
                    base.or_else(|| self.playlist_tracks.get(&key)?.ready().cloned())
                else {
                    return;
                };
                let mut preview = current.as_ref().clone();
                if !edit.apply(&mut preview) {
                    return;
                }
                Some((current, preview))
            }
        };
        if !self.begin_playlist_write(&playlist, shown.is_none()) {
            return;
        }
        let shown = shown.map(|(current, preview)| {
            self.selection = Default::default();
            self.playlist_changes.insert(
                key.clone(),
                PlaylistChange {
                    before: current.clone(),
                    edit: edit.clone(),
                    started: Instant::now(),
                    error: None,
                },
            );
            self.playlist_tracks
                .insert(key, Load::Ready(Arc::new(preview)));
            current
        });
        let source = playlist.source.clone();
        self.run_op(move || {
            let result = backend.playlist_tracks(&playlist.id).and_then(|tracks| {
                let tracks = match shown {
                    Some(shown) if retry => edit.apply_checked(&shown, tracks, true)?,
                    Some(shown) => edit.on_latest(&shown, tracks)?,
                    None => tracks,
                };
                let name = match &edit {
                    Edit::Rename(name) => name.trim(),
                    _ => &playlist.name,
                };
                let saved = backend.save_playlist(Some(&playlist.id), name, &tracks)?;
                Ok((saved, tracks))
            });
            Job::PlaylistSaved {
                source,
                previous: Some(playlist.id.clone()),
                result,
                note: None,
                open: false,
            }
        });
    }

    fn delete_playlist(&mut self, playlist: Playlist) {
        let Some(backend) = self.registry.get(&playlist.source) else {
            return;
        };
        if self
            .pending_playlists
            .get(&(playlist.source.clone(), playlist.id.clone()))
            .is_some_and(|p| p.renaming)
        {
            self.notify("Wait for the playlist rename to finish.".into(), true);
            return;
        }
        if self.view == View::Playlist(playlist.clone()) {
            self.apply(Action::Back);
        }
        let (source, id, name) = (playlist.source, playlist.id, playlist.name);
        self.run_op(move || Job::PlaylistDeleted {
            result: backend.delete_playlist(&id),
            source,
            id,
            name,
        });
    }

    fn start_dj(&mut self, seed: Seed) {
        let source = match &seed {
            Seed::Track(t) => t.source.clone(),
            _ => self.current_source().id.clone(),
        };
        self.dj_generation += 1;
        self.notify(format!("Auto DJ: {}", seed.label()), false);
        self.dj = Some(Dj {
            seed,
            source,
            busy: false,
            empty: 0,
            history: VecDeque::new(),
            relaxed: false,
        });
        self.request_mix(true, 12);
    }

    fn request_mix(&mut self, start: bool, count: usize) {
        let generation = self.dj_generation;
        let Some(dj) = &mut self.dj else { return };
        let Some(backend) = self.registry.get(&dj.source) else {
            self.dj = None;
            return;
        };
        dj.busy = true;
        // Recent tracks stay away; once the seed has nothing new left, only
        // what is about to play or just played does.
        let back = if dj.relaxed { 3 } else { 30 };
        let from = self.snap.index.unwrap_or(0).saturating_sub(back);
        let mut avoid: HashSet<String> = if dj.relaxed {
            HashSet::new()
        } else {
            dj.history.iter().cloned().collect()
        };
        if !start {
            avoid.extend(self.snap.queue.iter().skip(from).map(|t| t.id.clone()));
        }
        let seed = dj.seed.clone();
        self.spawn(move || Job::Mix {
            result: backend.mix(&seed, count, &avoid),
            generation,
            start,
        });
    }

    /// Top the queue up before it runs out.
    fn feed_dj(&mut self) {
        let Some(dj) = &self.dj else { return };
        if dj.busy {
            return;
        }
        let left = match self.snap.index {
            Some(i) => self.snap.queue.len().saturating_sub(i + 1),
            None => 0,
        };
        let ended = self.snap.state == PlayState::Stopped && !self.snap.queue.is_empty();
        if left < 3 || ended {
            self.request_mix(false, 10);
        }
    }

    fn reconnect(&mut self, index: usize) {
        let Some(source) = self.sources.get(index) else {
            return;
        };
        if let Some(server) = self.config.server(&source.id).cloned() {
            match remote::connect(&server, &self.config) {
                Ok(backend) => self.registry.insert(&server.id, backend),
                Err(e) => self.sources[index].albums = Load::Failed(e),
            }
        }
    }

    fn play_artist(&mut self, name: String, intent: Intent) {
        let albums = self.albums_by(&name);
        let Some(backend) = self.registry.get(&self.current_source().id) else {
            return;
        };
        self.notify(format!("Loading {name}…"), false);
        self.spawn(move || {
            let mut tracks = Vec::new();
            for album in &albums {
                if let Ok(mut t) = backend.album_tracks(&album.id) {
                    tracks.append(&mut t);
                }
            }
            Job::ArtistTracks { tracks, intent }
        });
    }

    fn drain_jobs(&mut self) {
        while let Ok(job) = self.jobs_rx.try_recv() {
            match job {
                Job::Albums { source, result } => {
                    let Some(state) = self.sources.iter_mut().find(|s| s.id == source) else {
                        continue;
                    };
                    match result {
                        Ok(albums) => {
                            let artists = artists_of(&albums);
                            let keys = artists.iter().map(|a| sort_key(&a.name));
                            state.initials = cards::initials(keys);
                            state.artists = Arc::new(artists);
                            let (genres, decades) = facets(&albums);
                            state.genres = Arc::new(genres);
                            state.decades = Arc::new(decades);
                            state.faces = Arc::new(faces(&albums));
                            state.albums = Load::Ready(Arc::new(albums));
                        }
                        Err(e) => state.albums = Load::Failed(e),
                    }
                    if self.view == View::Home {
                        self.check_home();
                    }
                }
                Job::Tracks {
                    source,
                    album,
                    result,
                    intent,
                } => match result {
                    Ok(tracks) => {
                        if let Some(intent) = intent {
                            self.queue_tracks(tracks.clone(), intent);
                        }
                        self.tracks
                            .insert((source, album), Load::Ready(Arc::new(tracks)));
                    }
                    Err(e) => {
                        if intent.is_some() {
                            self.notify(format!("Could not load the album: {e}"), true);
                        }
                        self.tracks.insert((source, album), Load::Failed(e));
                    }
                },
                Job::ArtistTracks { tracks, intent } => {
                    self.toast = None;
                    self.queue_tracks(tracks, intent);
                }
                Job::Search {
                    source,
                    query,
                    result,
                } => {
                    if self.search.sent == (query, source) {
                        self.search.tracks = match result {
                            Ok(t) => Load::Ready(t),
                            Err(e) => Load::Failed(e),
                        };
                    }
                }
                Job::Scanned(count) => {
                    self.scan = None;
                    self.songs.remove(LOCAL_SOURCE);
                    self.playlist_tracks
                        .retain(|(source, _), _| source != LOCAL_SOURCE);
                    // Album ids of rescanned files are stable; only the list
                    // and the covers of changed files need reloading.
                    self.tracks.retain(|(source, _), _| source != LOCAL_SOURCE);
                    self.covers.retry_missing();
                    if let Some(local) = self.sources.first_mut() {
                        local.albums = Load::Idle;
                    }
                    self.load_albums(0);
                    let _ = count;
                }
                Job::Opened { tracks, refused } => {
                    let files = plural(refused, "file");
                    if refused > 0 && tracks.is_empty() {
                        let those = if refused == 1 {
                            "This file"
                        } else {
                            "These files"
                        };
                        self.notify(format!("{those} cannot be played."), true);
                    } else if refused > 0 {
                        self.notify(format!("{refused} {files} cannot be played."), true);
                    } else if tracks.is_empty() {
                        self.notify("There is no music in there.".into(), true);
                    }
                    self.queue_tracks(tracks, Intent::Play);
                }
                Job::SignedIn(result) => {
                    self.form.busy = false;
                    match result {
                        Ok(server) => {
                            let name = server.name.clone();
                            self.config.servers.push(server.clone());
                            self.save_config();
                            self.add_source(&server);
                            let index = self.sources.len() - 1;
                            self.load_albums(index);
                            self.form = ServerForm::default();
                            self.notify(format!("Connected to {name}"), false);
                        }
                        Err(e) => self.form.error = Some(e),
                    }
                }
                Job::Folder(Some(path)) => self.add_folder(path),
                Job::Folder(None) => {}
                Job::Lyrics { key, result } => {
                    let value = match result {
                        Ok(lyrics) => Load::Ready(lyrics.map(Arc::new)),
                        Err(e) => Load::Failed(e),
                    };
                    self.lyrics.insert(key, value);
                }
                Job::Songs { source, result } => {
                    // Arrived after the page was left: not needed any more.
                    if source == LOCAL_SOURCE && self.view != View::Songs {
                        continue;
                    }
                    self.song_order = None;
                    self.songs.insert(
                        source,
                        match result {
                            Ok(t) => Load::Ready(Arc::new(t)),
                            Err(e) => Load::Failed(e),
                        },
                    );
                }
                Job::Playlists { source, result } => {
                    let value = match result {
                        Ok(list) => Load::Ready(Arc::new(list)),
                        // A list that loaded before stays when a refresh fails.
                        Err(e) => match self.playlists.remove(&source) {
                            Some(Load::Ready(old)) => Load::Ready(old),
                            _ => Load::Failed(e),
                        },
                    };
                    self.playlists.insert(source, value);
                }
                Job::PlaylistTracks {
                    source,
                    id,
                    result,
                    intent,
                } => {
                    let pending = self
                        .pending_playlists
                        .contains_key(&(source.clone(), id.clone()));
                    match result {
                        Ok(tracks) => {
                            if let Some(intent) = intent {
                                if tracks.is_empty() {
                                    self.notify("The playlist is empty.".into(), false);
                                }
                                self.queue_tracks(tracks.clone(), intent);
                            }
                            if !pending {
                                self.playlist_tracks
                                    .insert((source, id), Load::Ready(Arc::new(tracks)));
                            }
                        }
                        Err(e) => {
                            if intent.is_some() {
                                self.notify(format!("Could not load the playlist: {e}"), true);
                            }
                            if !pending {
                                self.playlist_tracks.insert((source, id), Load::Failed(e));
                            }
                        }
                    }
                }
                Job::PlaylistSaved {
                    source,
                    previous,
                    result,
                    note,
                    open,
                } => self.playlist_saved(source, previous, result, note, open),
                Job::PlaylistDeleted {
                    source,
                    id,
                    name,
                    result,
                } => {
                    match result {
                        Ok(()) => {
                            self.playlist_changes.remove(&(source.clone(), id.clone()));
                            self.playlist_tracks.remove(&(source.clone(), id));
                            self.notify(format!("Deleted “{name}”"), false);
                        }
                        Err(e) => self.notify(format!("Could not delete “{name}”: {e}"), true),
                    }
                    self.reload_playlists_of(&source);
                }
                Job::Mix {
                    generation,
                    start,
                    result,
                } => self.mixed(generation, start, result),
                Job::Liked { source, result } => self.liked_loaded(source, result),
                Job::LikeSaved { what, on, result } => self.like_saved(what, on, result),
                Job::Home { source, result } => self.home_made(source, result),
                Job::Smart { source, id, result } => self.smart_picked(source, id, result),
            }
        }
    }

    fn playlist_saved(
        &mut self,
        source: String,
        previous: Option<String>,
        result: Result<(Playlist, Vec<Track>), String>,
        note: Option<String>,
        open: bool,
    ) {
        // The worker returns writes in FIFO order. Only the last reply
        // may replace the optimistic preview or trigger a reload.
        if let Some(id) = &previous {
            let key = (source.clone(), id.clone());
            if let Some(pending) = self.pending_playlists.get_mut(&key) {
                pending.writes -= 1;
                if pending.writes > 0 {
                    match result {
                        Err(e) => {
                            self.notify(format!("The playlist could not be saved: {e}"), true)
                        }
                        Ok(_) => {
                            if let Some(note) = note {
                                self.notify(note, false);
                            }
                        }
                    }
                    return;
                }
                self.pending_playlists.remove(&key);
                if let Some(change) = self.playlist_changes.get_mut(&key) {
                    change.error = result.as_ref().err().cloned();
                }
            }
        }
        match result {
            Ok((playlist, tracks)) => {
                if let Some(old) = &previous
                    && *old != playlist.id
                {
                    self.playlist_tracks.remove(&(source.clone(), old.clone()));
                }
                self.playlist_tracks.insert(
                    (source.clone(), playlist.id.clone()),
                    Load::Ready(Arc::new(tracks)),
                );
                // The open page follows a rename.
                if let View::Playlist(shown) = &self.view
                    && shown.source == source
                    && Some(&shown.id) == previous.as_ref()
                {
                    self.view = View::Playlist(playlist.clone());
                }
                if let Some(note) = note {
                    self.notify(note, false);
                }
                if open {
                    self.navigate(View::Playlist(playlist));
                }
            }
            Err(e) => {
                let inline = matches!(&self.view, View::Playlist(p)
                    if p.source == source && Some(&p.id) == previous.as_ref()
                    && self.playlist_changes.contains_key(&(source.clone(),p.id.clone())));
                if !inline {
                    self.notify(format!("The playlist could not be saved: {e}"), true);
                }
                // Show what the source really has.
                if let Some(id) = previous {
                    self.playlist_tracks.remove(&(source.clone(), id.clone()));
                    if let View::Playlist(p) = self.view.clone()
                        && p.id == id
                        && p.source == source
                    {
                        self.request_playlist(&p, None);
                    }
                }
            }
        }
        self.reload_playlists_of(&source);
    }

    fn mixed(&mut self, generation: u64, start: bool, result: Result<Vec<Track>, String>) {
        if generation != self.dj_generation {
            return;
        }
        let Some(dj) = &mut self.dj else { return };
        dj.busy = false;
        match result {
            Ok(tracks) if tracks.is_empty() => {
                dj.empty += 1;
                if !start && !dj.relaxed {
                    dj.relaxed = true;
                    dj.history.clear();
                    dj.empty = 0;
                } else if start || dj.empty >= 2 {
                    let label = dj.seed.label();
                    self.dj = None;
                    self.notify(
                        format!("The Auto DJ found nothing more for {label}."),
                        false,
                    );
                }
            }
            Ok(tracks) => {
                dj.empty = 0;
                for t in &tracks {
                    dj.history.push_back(t.id.clone());
                }
                while dj.history.len() > 400 {
                    dj.history.pop_front();
                }
                if start {
                    self.send(Command::SetQueue { tracks, start: 0 });
                } else {
                    let ended = self.snap.state == PlayState::Stopped;
                    let at = self.snap.queue.len();
                    self.send(Command::Append(tracks));
                    if ended {
                        self.send(Command::Jump(at));
                    }
                }
            }
            Err(e) => {
                self.dj = None;
                self.notify(format!("The Auto DJ stopped: {e}"), true);
            }
        }
    }

    pub fn add_folder(&mut self, path: PathBuf) {
        if !path.is_dir() {
            self.notify(format!("{} is not a folder", path.display()), true);
            return;
        }
        if self.config.music_folders.contains(&path) {
            return;
        }
        self.config.music_folders.push(path);
        self.save_config();
        self.folder_input.clear();
        self.rescan();
    }

    pub fn remove_folder(&mut self, index: usize) {
        if index < self.config.music_folders.len() {
            self.config.music_folders.remove(index);
            self.save_config();
            self.rescan();
        }
    }

    pub fn pick_folder(&self) {
        let Some(tool) = self.picker else { return };
        let home = std::env::var("HOME").unwrap_or_else(|_| "/".into());
        self.spawn(move || {
            let mut command = std::process::Command::new(tool);
            if tool == "kdialog" {
                command.args([
                    "--getexistingdirectory",
                    &home,
                    "--title",
                    "Add a music folder",
                ]);
            } else {
                command.args([
                    "--file-selection",
                    "--directory",
                    "--title=Add a music folder",
                ]);
            }
            let path = command
                .output()
                .ok()
                .filter(|o| o.status.success())
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .map(|s| PathBuf::from(s.trim_end_matches('\n')))
                .filter(|p| p.is_absolute());
            Job::Folder(path)
        });
    }

    pub fn connect_server(&mut self) {
        let Some(kind) = self.form.kind else { return };
        let url = match crate::source::normalise_url(&self.form.url) {
            Ok(url) => url,
            Err(e) => {
                self.form.error = Some(e);
                return;
            }
        };
        if self.form.username.trim().is_empty() {
            self.form.error = Some("enter the user name".into());
            return;
        }
        self.form.busy = true;
        self.form.error = None;
        let username = self.form.username.trim().to_string();
        let password = std::mem::take(&mut self.form.password);
        let name = if self.form.name.trim().is_empty() {
            url.split("://")
                .nth(1)
                .unwrap_or(&url)
                .split('/')
                .next()
                .unwrap_or("Server")
                .to_string()
        } else {
            self.form.name.trim().to_string()
        };
        let device_id = self.config.device_id.clone();
        self.spawn(move || {
            let result =
                remote::sign_in(kind, &url, &username, &password, &device_id).and_then(|signed| {
                    let server = ServerConfig {
                        id: format!("server-{}", crate::config::random_hex(12)),
                        kind,
                        name,
                        url,
                        username,
                        user_id: signed.user_id,
                    };
                    secrets::store(&server.id, &signed.secret)
                        .map_err(|e| format!("the login could not be stored: {e}"))?;
                    Ok(server)
                });
            Job::SignedIn(result)
        });
    }

    pub fn remove_server(&mut self, id: &str) {
        secrets::delete(id);
        self.config.servers.retain(|s| s.id != id);
        self.registry.remove(id);
        self.covers.forget_source(id);
        self.tracks.retain(|(source, _), _| source != id);
        self.playlist_tracks.retain(|(source, _), _| source != id);
        self.playlist_changes.retain(|(source, _), _| source != id);
        self.playlists.remove(id);
        self.songs.remove(id);
        self.liked.remove(id);
        self.smart_tracks.retain(|(source, _), _| source != id);
        self.forget_home(id);
        if self.dj.as_ref().is_some_and(|d| d.source == id) {
            self.dj = None;
        }
        if let Some(pos) = self.sources.iter().position(|s| s.id == id) {
            self.sources.remove(pos);
            if self.source >= pos {
                self.source = self.source.saturating_sub(1);
            }
        }
        self.save_config();
    }

    fn update_search(&mut self) {
        let query = self.query.trim().to_string();
        let source = self.current_source().id.clone();
        if query.is_empty() {
            self.search.tracks = Load::Idle;
            self.search.sent = Default::default();
            return;
        }
        let key = (query.clone(), source.clone());
        if self.search.sent == key {
            return;
        }
        // Local search is instant; servers get a short pause after typing.
        let delay = if source == LOCAL_SOURCE { 80 } else { 350 };
        let waited = self.search.changed.elapsed();
        if waited < Duration::from_millis(delay) {
            self.ctx
                .request_repaint_after(Duration::from_millis(delay) - waited);
            return;
        }
        let Some(backend) = self.registry.get(&source) else {
            return;
        };
        self.search.sent = key;
        self.search.tracks = Load::Loading;
        self.spawn(move || Job::Search {
            result: backend.search_tracks(&query),
            query,
            source,
        });
    }

    /// Lyrics of the playing track, fetched on first need.
    pub fn current_lyrics(&mut self) -> Option<&Load<Option<Arc<Lyrics>>>> {
        let track = self.snap.current()?.clone();
        let key = (track.source.clone(), track.id.clone());
        let lookup = key.clone();
        if !self.lyrics.contains_key(&key) {
            let backend = self.registry.get(&track.source)?;
            if self.lyrics.len() > 64 {
                self.lyrics.clear();
            }
            self.lyrics.insert(key.clone(), Load::Loading);
            self.spawn(move || Job::Lyrics {
                result: backend.lyrics(&track),
                key,
            });
        }
        self.lyrics.get(&lookup)
    }

    pub fn set_accent_mode(&mut self, from_cover: bool, color: Option<[u8; 3]>) {
        self.config.accent_from_cover = from_cover;
        if let Some(c) = color {
            self.config.accent = c;
        }
        self.dirty.get_or_insert_with(Instant::now);
    }

    pub fn set_calm(&mut self, calm: bool) {
        self.config.reduce_motion = calm;
        widgets::set_calm(calm);
        theme::apply(&self.ctx, self.accent);
        self.save_config();
    }

    pub fn set_eq_gain(&mut self, band: usize, db: f32) {
        if band < self.config.eq_gains.len() {
            self.eq.set_gain(band, db);
            self.config.eq_gains = self.eq.gains();
            self.dirty.get_or_insert_with(Instant::now);
        }
    }

    pub fn set_eq_gains(&mut self, gains: [f32; 10]) {
        self.eq.set_gains(gains);
        self.config.eq_gains = self.eq.gains();
        self.dirty.get_or_insert_with(Instant::now);
    }

    pub fn set_eq_enabled(&mut self, on: bool) {
        self.eq.set_enabled(on);
        self.config.eq_enabled = on;
        self.save_config();
    }

    /// Albums and artists matching the query and filters, recomputed only
    /// when one of them changes.
    pub fn found(&mut self, query: &str) -> Found {
        let source = self.current_source();
        let Some(albums) = source.albums.ready().cloned() else {
            return Default::default();
        };
        let key: FoundKey = (
            query.to_string(),
            self.source,
            Arc::as_ptr(&albums) as usize,
            self.search.genre.clone(),
            self.search.decade,
        );
        if let Some((k, found)) = &self.search.found
            && *k == key
        {
            return found.clone();
        }
        let matcher = Matcher::new(query);
        let mut scored: Vec<(u32, &Album)> = albums
            .iter()
            .filter(|a| self.search.keeps(a.genre.as_deref(), a.year))
            .filter_map(|a| {
                if matcher.is_empty() {
                    Some((0, a))
                } else {
                    matcher.score(&a.haystack()).map(|s| (s, a))
                }
            })
            .collect();
        // Albums by the artist searched for come before those that only name
        // them. Stable: equal scores keep the source's order.
        let wanted = crate::model::fold(query);
        scored.sort_by_key(|(s, a)| {
            let theirs = !wanted.is_empty() && crate::model::fold(&a.artist) == wanted;
            std::cmp::Reverse((theirs, *s))
        });
        let found: Vec<Album> = scored.into_iter().map(|(_, a)| a.clone()).collect();
        let artists: Vec<Artist> = if matcher.is_empty() {
            Vec::new()
        } else {
            let mut scored: Vec<(u32, &Artist)> = source
                .artists
                .iter()
                .filter_map(|a| matcher.score(&crate::model::fold(&a.name)).map(|s| (s, a)))
                .collect();
            scored.sort_by_key(|(s, a)| std::cmp::Reverse(artist_rank(&wanted, a, *s)));
            scored
                .into_iter()
                .take(16)
                .map(|(_, a)| a.clone())
                .collect()
        };
        let result: Found = (Arc::new(found), Arc::new(artists));
        self.search.found = Some((key, result.clone()));
        result
    }

    fn follow_player(&mut self, ctx: &egui::Context) {
        self.snap = self.player.snapshot();
        let key = self
            .snap
            .current()
            .map(|t| (t.source.clone(), t.id.clone()));
        if key != self.track_key {
            self.track_key = key;
            self.track_since = Instant::now();
        }
        if let Some((n, message)) = &self.snap.error
            && *n != self.seen_error
        {
            self.seen_error = *n;
            let message = message.clone();
            self.notify(message, true);
        }
        if self.snap.raise != self.seen_raise {
            self.seen_raise = self.snap.raise;
            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(ViewportCommand::Focus);
        }
        if self.snap.quit {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        if self.snap.state == PlayState::Playing || self.snap.state == PlayState::Loading {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        // Volume, shuffle and repeat are remembered.
        let (v, s, r) = (self.snap.volume, self.snap.shuffle, self.snap.repeat);
        if (v - self.config.volume).abs() > 0.001
            || s != self.config.shuffle
            || r != self.config.repeat
        {
            self.config.volume = v;
            self.config.shuffle = s;
            self.config.repeat = r;
            self.dirty.get_or_insert_with(Instant::now);
        }
        // Dragging the volume changes it every frame; write once it settles.
        if let Some(since) = self.dirty {
            if since.elapsed() > Duration::from_millis(1500) {
                self.dirty = None;
                let _ = self.config.save();
            } else {
                ctx.request_repaint_after(Duration::from_millis(1600));
            }
        }
    }

    /// The picture that colours the window: that of the opened album, artist
    /// or playlist, and of the playing track everywhere else.
    fn scene(&self) -> Option<(String, String)> {
        let own = match &self.view {
            View::Album(album) => Some((album.source.clone(), album.cover.clone()?)),
            View::Playlist(list) => list.cover.clone().map(|c| (list.source.clone(), c)),
            View::Mix(page) => page
                .mix
                .tracks
                .iter()
                .find_map(|t| Some((t.source.clone(), t.cover.clone()?))),
            View::Artist(name) => {
                let source = self.current_source();
                let artist = source
                    .artists
                    .iter()
                    .find(|a| a.name.eq_ignore_ascii_case(name));
                artist.and_then(|a| Some((source.id.clone(), a.cover.clone()?)))
            }
            _ => None,
        };
        own.or_else(|| {
            let track = self.snap.current()?;
            Some((track.source.clone(), track.cover.clone()?))
        })
    }

    fn follow_accent(&mut self, ctx: &egui::Context) {
        let scene = self.scene();
        let mut picture = None;
        let mut accent = theme::DEFAULT_ACCENT;
        if let Some((source, cover)) = &scene {
            if let Some(found) = self.covers.ambience(source, Some(cover)) {
                picture = Some(found.backdrop.clone());
                accent = found.accent.unwrap_or(accent);
            } else if self.covers.pending(source, cover) {
                // The old colours stay until the new ones are known.
                picture = self.backdrop.clone();
                accent = self.accent;
            }
        }
        // A new picture cross-fades the room instead of switching it.
        if picture.as_ref().map(|t| t.id()) != self.backdrop.as_ref().map(|t| t.id()) {
            if let Some(old) = self.backdrop.take() {
                self.backdrop_prev = Some((old, Instant::now()));
            }
            self.backdrop = picture;
        }
        let target = if self.config.accent_from_cover {
            accent
        } else {
            let [r, g, b] = self.config.accent;
            Color32::from_rgb(r, g, b)
        };
        if target != self.accent {
            let next = theme::mix(self.accent, target, 0.18);
            self.accent = if next == self.accent { target } else { next };
            ctx.request_repaint_after(Duration::from_millis(16));
        }
        if self.accent != self.applied_accent {
            self.applied_accent = self.accent;
            theme::apply(ctx, self.accent);
        }
    }

    fn keyboard(&mut self, ctx: &egui::Context) {
        if self.dialog.is_some() {
            return;
        }
        let typing = ctx.memory(|m| m.focused().is_some());
        let mut actions = Vec::new();
        let mut close_details = false;
        ctx.input(|i| {
            if i.modifiers.command && i.key_pressed(Key::F) {
                actions.push(Action::Navigate(View::Search));
            }
            if i.modifiers.alt && i.key_pressed(Key::ArrowLeft) {
                actions.push(Action::Back);
            }
            if i.modifiers.command && i.key_pressed(Key::Q) {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            if typing {
                return;
            }
            let louder = |by: f32| {
                let volume = (self.snap.volume + by).clamp(0.0, 1.0);
                Action::Player(Command::Volume(volume))
            };
            if i.modifiers.command && i.key_pressed(Key::ArrowUp) {
                actions.push(louder(0.05));
            }
            if i.modifiers.command && i.key_pressed(Key::ArrowDown) {
                actions.push(louder(-0.05));
            }
            if i.key_pressed(Key::Space) {
                actions.push(Action::Player(Command::Toggle));
            }
            if i.modifiers.command && i.key_pressed(Key::ArrowRight) {
                actions.push(Action::Player(Command::Next));
            } else if i.key_pressed(Key::ArrowRight) {
                actions.push(Action::Player(Command::Seek(self.snap.position + 10.0)));
            }
            if i.modifiers.command && i.key_pressed(Key::ArrowLeft) {
                actions.push(Action::Player(Command::Previous));
            } else if i.key_pressed(Key::ArrowLeft) && !i.modifiers.alt {
                actions.push(Action::Player(Command::Seek(
                    (self.snap.position - 10.0).max(0.0),
                )));
            }
            if i.key_pressed(Key::Escape) {
                if self.details.is_some() {
                    close_details = true;
                } else if !self.selection.rows.is_empty() {
                    actions.push(Action::ClearSelection);
                } else if self.view == View::NowPlaying {
                    actions.push(Action::Back);
                }
            }
            if i.key_pressed(Key::L) && !i.modifiers.command {
                actions.push(Action::ToggleLyrics);
            }
        });
        if close_details {
            self.details = None;
        }
        for action in actions {
            self.apply(action);
        }
    }

    /// Plays files, folders and playlists from anywhere on the computer.
    fn open_files(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let local = self.local.clone();
        self.spawn(move || {
            let (tracks, refused) = local.open_files(&paths);
            Job::Opened { tracks, refused }
        });
    }

    /// Keeps the size of the window for the next start.
    fn remember_window(&mut self, ctx: &egui::Context) {
        let (size, maximized, settled) = ctx.input(|i| {
            let window = i.viewport();
            let on = |state: Option<bool>| state.unwrap_or(false);
            let size = i.content_rect().size();
            let settled = !on(window.fullscreen) && !on(window.minimized);
            (size, on(window.maximized), settled)
        });
        if !settled {
            return;
        }
        let same = |a: f32, b: f32| (a - b).abs() < 1.0;
        let known = |[w, h]: [f32; 2]| same(w, size.x) && same(h, size.y);
        if maximized != self.config.maximized
            || !maximized && !self.config.window.is_some_and(known)
        {
            self.config.maximized = maximized;
            if !maximized {
                self.config.window = Some(size.into());
            }
            self.dirty.get_or_insert_with(Instant::now);
        }
    }

    fn drain_instance(&mut self, ctx: &egui::Context) {
        while let Ok(request) = self.instance_rx.try_recv() {
            match request {
                crate::instance::Request::Show => {
                    ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(ViewportCommand::Focus);
                }
                crate::instance::Request::Open(paths) => {
                    ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(ViewportCommand::Focus);
                    self.open_files(paths);
                }
            }
        }
        // Only X11 tells about files dropped onto the window.
        let dropped = ctx.input(|i| {
            let files = i.raw.dropped_files.iter();
            files
                .map(|f| f.path().to_path_buf())
                .filter(|path| path.is_absolute())
                .collect()
        });
        self.open_files(dropped);
    }

    fn toast_ui(&mut self, ctx: &egui::Context) {
        let Some((message, since, error)) = &self.toast else {
            return;
        };
        let life = if *error { 6.0 } else { 2.6 };
        let age = since.elapsed().as_secs_f32();
        if age > life {
            self.toast = None;
            return;
        }
        // Rises in, sinks out.
        let (enter, leave) = if widgets::calm() {
            (1.0, 1.0)
        } else {
            (
                egui::emath::easing::cubic_out((age / 0.28).min(1.0)),
                egui::emath::easing::cubic_in(((life - age) / 0.3).min(1.0)),
            )
        };
        let shown = enter.min(leave);
        if shown < 1.0 {
            ctx.request_repaint();
        } else {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
        let message = message.clone();
        let error = *error;
        egui::Area::new(egui::Id::new("toast"))
            .anchor(
                egui::Align2::CENTER_BOTTOM,
                egui::vec2(0.0, -110.0 + 14.0 * (1.0 - shown)),
            )
            .interactable(false)
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                ui.multiply_opacity(shown);
                egui::Frame::NONE
                    .fill(Color32::from_rgb(0x22, 0x1F, 0x1C))
                    .stroke(egui::Stroke::new(
                        1.0,
                        if error {
                            theme::DANGER.gamma_multiply(0.6)
                        } else {
                            theme::line()
                        },
                    ))
                    .corner_radius(12)
                    .inner_margin(egui::Margin::symmetric(16, 10))
                    .shadow(egui::epaint::Shadow {
                        offset: [0, 6],
                        blur: 20,
                        spread: 0,
                        color: theme::black(120),
                    })
                    .show(ui, |ui| {
                        ui.set_max_width(520.0);
                        ui.label(
                            egui::RichText::new(message)
                                .font(theme::sans(13.5))
                                .color(if error { theme::DANGER } else { theme::TEXT }),
                        );
                    });
            });
    }
}

/// Development aid: `CANORA_CAPTURE=file.png` saves a picture of the window
/// after `CANORA_CAPTURE_AFTER` seconds (default 6) and quits;
/// `CANORA_VIEW` picks the page (albums, artists, nowplaying, settings,
/// search:<query>, album:<n>).
#[cfg(debug_assertions)]
fn debug_capture(app: &mut App, ctx: &egui::Context) {
    use std::sync::OnceLock;
    static START: OnceLock<Instant> = OnceLock::new();
    static VIEW_SET: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let Ok(path) = std::env::var("CANORA_CAPTURE") else {
        return;
    };
    let start = *START.get_or_init(Instant::now);
    let after: f32 = std::env::var("CANORA_CAPTURE_AFTER")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(6.0);
    if !VIEW_SET.load(Ordering::Relaxed) && start.elapsed().as_secs_f32() > after * 0.5 {
        VIEW_SET.store(true, Ordering::Relaxed);
        if let Some(i) = std::env::var("CANORA_SOURCE")
            .ok()
            .and_then(|v| v.parse().ok())
        {
            app.apply(Action::SelectSource(i));
        }
        let view = std::env::var("CANORA_VIEW").unwrap_or_default();
        if let Some(q) = view.strip_prefix("search:") {
            app.query = q.to_string();
            app.view = View::Search;
        } else if let Some(n) = view.strip_prefix("album:") {
            let n: usize = n.parse().unwrap_or(0);
            if let Some(album) = app
                .current_source()
                .albums
                .ready()
                .and_then(|a| a.get(n).cloned())
            {
                app.navigate(View::Album(album));
            }
        } else {
            if let Some(n) = view.strip_prefix("playlist:") {
                let n: usize = n.parse().unwrap_or(0);
                let source = app.current_source().id.clone();
                if let Some(Load::Ready(list)) = app.playlists.get(&source)
                    && let Some(p) = list.get(n).cloned()
                {
                    app.navigate(View::Playlist(p));
                }
            }
            app.view = match view.as_str() {
                "songs" => View::Songs,
                "home" => View::Home,
                "favourites" => View::Favourites,
                v if v.starts_with("mix:") || v.starts_with("smart:") => {
                    let n: usize = v
                        .split(':')
                        .nth(1)
                        .and_then(|n| n.parse().ok())
                        .unwrap_or(0);
                    let source = app.current_source().id.clone();
                    let mix = match app.home.get(&source) {
                        Some(Load::Ready(s)) => s.home.mixes.get(n).cloned(),
                        _ => None,
                    };
                    match (v.starts_with("mix:"), mix, app.smart.get(n)) {
                        (true, Some(mix), _) => View::Mix(picks::MixPage {
                            label: "Mix of the day",
                            mix: Arc::new(mix),
                        }),
                        (false, _, Some(smart)) => View::Smart(smart.id.clone()),
                        _ => View::Home,
                    }
                }
                "stats" => View::Stats,
                "dj" => View::AutoDj,
                v if v.starts_with("playlist:") => app.view.clone(),
                "artists" => View::Artists,
                v if v.starts_with("artist:") => View::Artist(v[7..].to_string()),
                "nowplaying" => View::NowPlaying,
                "settings" => View::Settings,
                _ => View::Albums,
            };
            app.arrived();
        }
        if std::env::var("CANORA_QUEUE").is_ok() {
            app.queue_open = true;
        }
        if let Some(n) = std::env::var("CANORA_PLAY")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            && let Some(album) = app
                .current_source()
                .albums
                .ready()
                .and_then(|a| a.get(n).cloned())
        {
            app.apply(Action::PlayAlbum(album, Intent::Play));
        }
    }
    if let Ok(dj) = std::env::var("CANORA_DJ")
        && app.dj.is_none()
        && start.elapsed().as_secs_f32() > after * 0.3
        && app.current_source().albums.ready().is_some()
    {
        let seed = match dj.split_once(':') {
            Some(("genre", g)) => crate::mix::Seed::Genre(g.to_string()),
            Some(("artist", a)) => crate::mix::Seed::Artist(a.to_string()),
            _ => crate::mix::Seed::Everything,
        };
        // SAFETY: single-threaded debug aid; nothing reads it concurrently.
        unsafe { std::env::remove_var("CANORA_DJ") };
        app.apply(Action::StartDj(seed));
    }
    if let Ok(name) = std::env::var("CANORA_DIALOG")
        && app.dialog.is_none()
        && start.elapsed().as_secs_f32() > after * 0.6
    {
        // SAFETY: as above.
        unsafe { std::env::remove_var("CANORA_DIALOG") };
        app.dialog = Some(Dialog::NewPlaylist {
            source: app.current_source().id.clone(),
            pick: Pick::Tracks(Vec::new()),
            name,
        });
    }
    if std::env::var("CANORA_DETAILS").is_ok() && app.details.is_none() {
        app.details = app.snap.current().cloned();
    }
    ctx.request_repaint_after(Duration::from_millis(100));
    if start.elapsed().as_secs_f32() > after {
        ctx.send_viewport_cmd(ViewportCommand::Screenshot(Default::default()));
    }
    let shot = ctx.input(|i| {
        i.raw.events.iter().find_map(|e| match e {
            egui::Event::Screenshot { image, .. } => Some(image.clone()),
            _ => None,
        })
    });
    if let Some(image) = shot {
        let [w, h] = image.size;
        let bytes: Vec<u8> = image.pixels.iter().flat_map(|p| p.to_array()).collect();
        if let Some(buf) = image::RgbaImage::from_raw(w as u32, h as u32, bytes) {
            let _ = buf.save(&path);
        }
        app.player.shutdown();
        std::process::exit(0);
    }
}

/// Development aid: `CANORA_SCRIPT` plays mouse input into the window, as
/// `seconds verb x y` steps separated by `;`. Verbs: move, left, right,
/// down, up, ctrl or shift for a left click with that key, and wheel, which
/// scrolls by x and y where the pointer is. Only this window sees the events.
#[cfg(debug_assertions)]
fn debug_script(ctx: &egui::Context, raw: &mut egui::RawInput) {
    use std::sync::{Mutex, OnceLock};
    type Step = (f32, String, egui::Pos2);
    static STEPS: OnceLock<(Instant, Mutex<VecDeque<Step>>)> = OnceLock::new();
    let (start, steps) = STEPS.get_or_init(|| {
        let script = std::env::var("CANORA_SCRIPT").unwrap_or_default();
        let steps = script
            .split(';')
            .filter_map(|step| {
                let mut words = step.split_whitespace();
                let at = words.next()?.parse().ok()?;
                let verb = words.next()?.to_string();
                let x = words.next()?.parse().ok()?;
                let y = words.next()?.parse().ok()?;
                Some((at, verb, egui::pos2(x, y)))
            })
            .collect();
        (Instant::now(), Mutex::new(steps))
    });
    let mut steps = steps.lock().unwrap();
    let Some((at, _, _)) = steps.front() else {
        return;
    };
    ctx.request_repaint_after(Duration::from_millis(30));
    if start.elapsed().as_secs_f32() < *at {
        return;
    }
    let Some((_, verb, pos)) = steps.pop_front() else {
        return;
    };
    let modifiers = match verb.as_str() {
        "ctrl" => egui::Modifiers::COMMAND,
        "shift" => egui::Modifiers::SHIFT,
        _ => egui::Modifiers::NONE,
    };
    raw.events.push(egui::Event::ModifiersChanged(modifiers));
    if verb == "wheel" {
        raw.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: pos.to_vec2(),
            phase: egui::TouchPhase::Move,
            modifiers,
        });
        return;
    }
    let (button, presses): (_, &[bool]) = match verb.as_str() {
        "left" | "ctrl" | "shift" => (egui::PointerButton::Primary, &[true, false]),
        "right" => (egui::PointerButton::Secondary, &[true, false]),
        "down" => (egui::PointerButton::Primary, &[true]),
        "up" => (egui::PointerButton::Primary, &[false]),
        _ => (egui::PointerButton::Primary, &[]),
    };
    raw.events.push(egui::Event::PointerMoved(pos));
    for &pressed in presses {
        raw.events.push(egui::Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers,
        });
    }
}

/// Genres by album count and the decades the albums come from.
fn facets(albums: &[Album]) -> (Vec<(String, usize)>, Vec<u32>) {
    let mut genres: HashMap<String, (String, usize)> = HashMap::new();
    let mut decades = std::collections::BTreeSet::new();
    for album in albums {
        if let Some(g) = &album.genre {
            genres
                .entry(g.to_lowercase())
                .or_insert_with(|| (g.clone(), 0))
                .1 += 1;
        }
        if album.year >= 1900 {
            decades.insert(album.decade());
        }
    }
    let mut genres: Vec<(String, usize)> = genres.into_values().collect();
    genres.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    (genres, decades.into_iter().collect())
}

/// Covers that stand for a genre, a decade and, under "", the whole library:
/// each from another artist.
fn faces(albums: &[Album]) -> HashMap<String, Vec<String>> {
    const EACH: usize = 4;
    let mut found: HashMap<String, Vec<&Album>> = HashMap::new();
    // Not the first ones of the alphabet every time.
    let step = (albums.len() / 97).max(1);
    let order = (0..step).flat_map(|start| albums.iter().skip(start).step_by(step));
    for album in order.filter(|a| a.cover.is_some()) {
        let genre = album.genre.as_ref().map(|g| g.to_lowercase());
        let decade = (album.year >= 1900).then(|| format!("{}s", album.decade()));
        for key in [Some(String::new()), genre, decade].into_iter().flatten() {
            let list = found.entry(key).or_default();
            if list.len() < EACH && list.iter().all(|a| a.artist != album.artist) {
                list.push(album);
            }
        }
    }
    found
        .into_iter()
        .map(|(key, list)| (key, list.iter().filter_map(|a| a.cover.clone()).collect()))
        .collect()
}

/// The tracks a pick stands for; an album is loaded from its source.
fn pick_tracks(backend: &dyn crate::source::Backend, pick: Pick) -> Result<Vec<Track>, String> {
    match pick {
        Pick::Tracks(t) => Ok(t),
        Pick::Album(a) => backend.album_tracks(&a.id),
        Pick::Albums(albums) => {
            let mut tracks = Vec::new();
            for album in &albums {
                tracks.append(&mut backend.album_tracks(&album.id)?);
            }
            Ok(tracks)
        }
        Pick::Artist(_) | Pick::Queue => Ok(Vec::new()),
    }
}

pub fn plural(n: usize, word: &str) -> String {
    if n == 1 {
        word.to_string()
    } else {
        format!("{word}s")
    }
}

impl eframe::App for App {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        theme::BASE.to_normalized_gamma_f32()
    }

    #[cfg(debug_assertions)]
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        debug_script(ctx, raw);
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if ctx.input(|i| i.viewport().close_requested()) {
            self.save_config();
            self.player.shutdown();
        }
        self.drain_instance(ctx);
        self.remember_window(ctx);
        self.drain_jobs();
        self.follow_player(ctx);
        self.covers.poll(ctx);
        self.follow_accent(ctx);
        self.keyboard(ctx);
        if self.view == View::Search {
            self.update_search();
        }
        self.feed_dj();
        if self.updater.wants_exit() {
            self.save_config();
            self.player.shutdown();
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        if matches!(
            self.updater.status(),
            update::Status::Checking | update::Status::Downloading(..)
        ) {
            ctx.request_repaint_after(Duration::from_millis(300));
        }
        if self.view == View::NowPlaying
            && self.config.show_lyrics
            && self.snap.state == PlayState::Playing
        {
            // Lines change on time; a tenth of a second is close enough.
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        let last = self.updater.last_check();
        if last != self.config.last_update_check {
            self.config.last_update_check = last;
            let _ = self.config.save();
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        #[cfg(debug_assertions)]
        debug_capture(self, &ctx);
        let mut actions = Vec::new();
        views::frame(self, ui, &mut actions);
        views::details_window(self, &ctx);
        lists::dialog(self, &ctx, &mut actions);
        for action in actions {
            self.apply(action);
        }
        self.toast_ui(&ctx);
    }
}

/// Order of artists found for `wanted`: the very name, then names that begin
/// with it, then by score and by how much there is of them.
fn artist_rank(wanted: &str, artist: &Artist, score: u32) -> (bool, bool, u32, usize) {
    let name = crate::model::fold(&artist.name);
    (
        name == wanted,
        name.starts_with(wanted),
        score,
        artist.album_count,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn songs(ids: &str) -> Vec<Track> {
        ids.chars()
            .map(|id| Track {
                id: id.to_string(),
                ..Default::default()
            })
            .collect()
    }

    #[test]
    fn undo_preserves_appends_and_retry_checks_the_original_rows() {
        let mut change = PlaylistChange {
            before: Arc::new(songs("abba")),
            edit: Edit::RemoveAll(vec![1, 3]),
            error: None,
            started: Instant::now(),
        };
        let (after, undo) = change.next();
        let restored = undo.on_latest(&after, songs("abc")).unwrap();
        assert_eq!(
            restored.iter().map(|t| t.id.as_str()).collect::<String>(),
            "abbac"
        );
        assert!(undo.on_latest(&after, songs("ba")).is_err());
        assert_eq!(undo.apply_checked(&after, restored, true).unwrap().len(), 5);
        change.error = Some("offline".into());
        let (before, retry) = change.next();
        assert!(retry.on_latest(&before, songs("ab")).is_err());
        assert_eq!(retry.on_latest(&before, songs("abba")).unwrap().len(), 2);
    }

    #[test]
    fn queued_edits_preserve_unseen_appends() {
        let mut shown = songs("aba");
        let mut latest = songs("abcd");
        assert!(Edit::Remove(1).on_latest(&shown, latest.clone()).is_err());
        latest = songs("abacd");
        for edit in [Edit::Move(0, 2), Edit::Remove(1), Edit::RemoveAll(vec![0])] {
            latest = edit.on_latest(&shown, latest).unwrap();
            assert!(edit.apply(&mut shown));
            assert!(
                latest
                    .iter()
                    .map(|t| &t.id)
                    .eq(shown.iter().chain(&songs("cd")).map(|t| &t.id))
            );
        }
        assert!(Edit::Remove(0).on_latest(&shown, vec![]).is_err());
    }

    #[test]
    fn the_artist_searched_for_comes_first() {
        let artist = |name: &str, album_count| Artist {
            name: name.into(),
            album_count,
            track_count: 0,
            genre: None,
            cover: None,
        };
        let mut found = [
            artist("Otis & Mina", 1),
            artist("Mina & Otis", 1),
            artist("Mina", 9),
        ];
        found.sort_by_key(|a| std::cmp::Reverse(artist_rank("mina", a, 5)));
        let names: Vec<&str> = found.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["Mina", "Mina & Otis", "Otis & Mina"]);
    }
}
