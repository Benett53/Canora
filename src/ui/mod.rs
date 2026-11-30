//! The window: state, background jobs and the actions views trigger.

mod icons;
mod settings;
mod theme;
mod views;
mod widgets;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use egui::{Color32, Key, ViewportCommand};

use crate::config::{Config, ServerConfig, ServerKind};
use crate::covers::Covers;
use crate::library::LocalLibrary;
use crate::model::{Album, Artist, LOCAL_SOURCE, Track, artists_of};
use crate::player::{self, Command, PlayState, Snapshot};
use crate::source::Registry;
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
}

#[derive(Clone, PartialEq)]
pub enum View {
    Albums,
    Artists,
    Artist(String),
    Album(Album),
    Search,
    NowPlaying,
    Settings,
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
    RetryAlbums(usize),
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
    SignedIn(Result<ServerConfig, String>),
    Folder(Option<PathBuf>),
}

/// Source index, order and identity of the album list a sorted copy was made from.
pub type SortKey = (usize, Sort, usize);

pub struct SearchState {
    /// Query and source the results belong to.
    pub sent: (String, String),
    pub tracks: Load<Vec<Track>>,
    pub changed: Instant,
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
    pub sorted: Option<(SortKey, Arc<Vec<Album>>)>,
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
}

impl App {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        config: Config,
        registry: Registry,
        local: Arc<LocalLibrary>,
        player: player::Handle,
        instance_rx: Receiver<crate::instance::Request>,
    ) -> Self {
        let ctx = cc.egui_ctx.clone();
        install_fonts(&ctx);
        theme::apply(&ctx, theme::DEFAULT_ACCENT);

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

        let mut app = Self {
            registry,
            local,
            player,
            snap: Snapshot::default(),
            covers,
            sources: Vec::new(),
            source: 0,
            view: View::Albums,
            back: Vec::new(),
            query: String::new(),
            search: SearchState {
                sent: Default::default(),
                tracks: Load::Idle,
                changed: Instant::now(),
            },
            tracks: HashMap::new(),
            jobs_tx,
            jobs_rx,
            scan: None,
            toast: None,
            form: ServerForm::default(),
            folder_input: String::new(),
            updater,
            accent: theme::DEFAULT_ACCENT,
            applied_accent: theme::DEFAULT_ACCENT,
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

    fn build_sources(&mut self) {
        self.sources.clear();
        self.sources.push(SourceState {
            id: LOCAL_SOURCE.into(),
            name: "Local files".into(),
            kind: SourceKind::Local,
            albums: Load::Idle,
            artists: Arc::default(),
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
        if self.view != view {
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
        match action {
            Action::Navigate(view) => {
                if view == View::Search {
                    self.focus_search = true;
                }
                self.navigate(view)
            }
            Action::Back => {
                if let Some(view) = self.back.pop() {
                    self.view = view;
                }
            }
            Action::SelectSource(index) => {
                if index < self.sources.len() {
                    self.source = index;
                    self.save_config();
                    if !matches!(self.sources[index].albums, Load::Ready(_) | Load::Loading) {
                        self.load_albums(index);
                    }
                    if !matches!(self.view, View::Albums | View::Artists | View::Search) {
                        self.navigate(View::Albums);
                    }
                }
            }
            Action::PlayAlbum(album, intent) => self.request_tracks(&album, Some(intent)),
            Action::PlayArtist(name, intent) => self.play_artist(name, intent),
            Action::PlayTracks(tracks, start) => self.send(Command::SetQueue { tracks, start }),
            Action::Queue(tracks, intent) => self.queue_tracks(tracks, intent),
            Action::Player(command) => self.send(command),
            Action::ToggleQueue => self.queue_open = !self.queue_open,
            Action::RetryAlbums(index) => {
                if let Some(source) = self.sources.get_mut(index) {
                    source.albums = Load::Idle;
                }
                self.reconnect(index);
                self.load_albums(index);
            }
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
        let source = self.current_source();
        let Some(albums) = source.albums.ready() else {
            return;
        };
        let albums: Vec<Album> = albums
            .iter()
            .filter(|a| a.artist.eq_ignore_ascii_case(&name))
            .cloned()
            .collect();
        let Some(backend) = self.registry.get(&source.id) else {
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
                            state.artists = Arc::new(artists_of(&albums));
                            state.albums = Load::Ready(Arc::new(albums));
                        }
                        Err(e) => state.albums = Load::Failed(e),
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

    fn follow_player(&mut self, ctx: &egui::Context) {
        self.snap = self.player.snapshot();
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

    fn follow_accent(&mut self, ctx: &egui::Context) {
        let target = match self.snap.current().cloned() {
            Some(track) => self
                .covers
                .ambience(&track.source, track.cover.as_deref())
                .and_then(|a| a.accent)
                .unwrap_or(theme::DEFAULT_ACCENT),
            None => theme::DEFAULT_ACCENT,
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
        let typing = ctx.memory(|m| m.focused().is_some());
        let mut actions = Vec::new();
        ctx.input(|i| {
            if i.modifiers.command && i.key_pressed(Key::F) {
                actions.push(Action::Navigate(View::Search));
            }
            if i.modifiers.alt && i.key_pressed(Key::ArrowLeft) {
                actions.push(Action::Back);
            }
            if typing {
                return;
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
            if i.key_pressed(Key::Escape) && self.view == View::NowPlaying {
                actions.push(Action::Back);
            }
        });
        for action in actions {
            self.apply(action);
        }
    }

    fn drain_instance(&mut self, ctx: &egui::Context) {
        while let Ok(request) = self.instance_rx.try_recv() {
            match request {
                crate::instance::Request::Show => {
                    ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(ViewportCommand::Focus);
                }
            }
        }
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
        ctx.request_repaint_after(Duration::from_millis(200));
        let message = message.clone();
        let error = *error;
        egui::Area::new(egui::Id::new("toast"))
            .anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0.0, -110.0))
            .interactable(false)
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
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
            app.view = match view.as_str() {
                "artists" => View::Artists,
                "nowplaying" => View::NowPlaying,
                "settings" => View::Settings,
                _ => View::Albums,
            };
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

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if ctx.input(|i| i.viewport().close_requested()) {
            self.save_config();
            self.player.shutdown();
        }
        self.drain_instance(ctx);
        self.drain_jobs();
        self.follow_player(ctx);
        self.covers.poll(ctx);
        self.follow_accent(ctx);
        self.keyboard(ctx);
        if self.view == View::Search {
            self.update_search();
        }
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
        for action in actions {
            self.apply(action);
        }
        self.toast_ui(&ctx);
    }
}
