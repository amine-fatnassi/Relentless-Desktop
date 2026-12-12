//! The interface's state: where the user is, what the player shows, and what each click does.
//! Everything here runs on the interface thread; slow work goes to the runtime and comes back.
use crate::core::Core;
use crate::models::{ArtistPage, CollectionPage, Item, Shelf, Song};
use crate::platform::{self, Command, Media};
use crate::player::{self, Host, Player};
use crate::{images, lyrics, App, Block, Btn, Covers, Lyric, Theme};
use slint::winit_030::{winit, EventResult, WinitWindowAccessor};
use slint::{CloseRequestResponse, ComponentHandle, Model, ModelRc, SharedString, Timer, TimerMode, VecModel};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::Arc;
use std::time::Duration;

pub type Run = Rc<dyn Fn(&mut State)>;

pub fn run(f: impl Fn(&mut State) + 'static) -> Run {
    Rc::new(f)
}

#[derive(Clone, PartialEq)]
pub enum Route {
    Home,
    Search,
    Library,
    Downloads,
    Stats,
    Settings,
    Album(String),
    Playlist(String),
    Artist(String),
    Saved(String),
    Group(String),
}

pub const TABS: [Route; 6] = [Route::Home, Route::Search, Route::Library, Route::Downloads, Route::Stats, Route::Settings];

/// What a page has loaded, and what's picked on it.
#[derive(Default)]
pub struct Data {
    pub loading: bool,
    pub error: Option<String>,
    pub shelves: Vec<Shelf>,
    pub next: Option<String>,
    pub more_busy: bool,
    pub items: Vec<Item>,
    pub songs: Vec<Song>,
    pub extra: Vec<Song>,
    pub hits: Option<Shelf>,
    pub collection: Option<CollectionPage>,
    pub artist: Option<ArtistPage>,
    /// How far each shelf is scrolled.
    pub offsets: HashMap<String, i32>,
    pub unfolded: HashSet<String>,
    pub picked: HashSet<String>,
    pub anchor: usize,
    pub selecting: bool,
}

pub struct Page {
    pub id: u64,
    pub route: Route,
    pub d: Data,
    pub scroll: f32,
}

#[derive(Clone)]
pub struct SongRef {
    pub songs: Rc<Vec<Song>>,
    pub index: usize,
    pub play: Rc<dyn Fn(&mut State, usize)>,
    /// Set on the channel's own playlist.
    pub owned: Option<String>,
    /// Set in "Up next".
    pub queued: Option<usize>,
}

#[derive(Clone)]
pub enum CardRef {
    Item(Item),
    Saved(String),
    Group(String),
    Artist(String),
    /// A song shown as a tile.
    Song(SongRef),
    /// The tile at the start of Playlists that makes a new one.
    NewPlaylist,
}

pub enum Act {
    None,
    Song(SongRef),
    Cards(Vec<CardRef>),
    Buttons(Vec<Run>),
    Arrows(String, usize),
    /// The banner on Home: the songs or collections it pages through.
    Hero(Vec<Item>),
}

pub struct Row {
    pub block: Block,
    pub act: Act,
}

#[derive(Clone)]
pub struct Mark {
    pub done: bool,
    pub failed: bool,
    pub cover: Option<PathBuf>,
    pub percent: u8,
}

pub struct State {
    pub ui: App,
    pub core: Arc<Core>,
    pub runtime: tokio::runtime::Handle,
    pub player: Player,
    pub stack: Vec<Page>,
    next_page: u64,
    pub rows: Vec<Row>,
    model: Rc<VecModel<Block>>,
    pub panel_rows: Vec<Row>,
    panel_model: Rc<VecModel<Block>>,
    pub side_rows: Vec<Row>,
    side_model: Rc<VecModel<Block>>,
    lyric_model: Rc<VecModel<Lyric>>,
    lyric_times: Vec<u64>,
    lyric_now: Option<usize>,
    pub lyrics_for: String,
    pub related_for: String,
    pub related: Vec<Shelf>,
    pub related_busy: bool,
    pub panel: i32,
    panel_id: i32,
    pub expanded: bool,
    pub show_earlier: bool,
    pub marks: HashMap<String, Mark>,
    pub head: Vec<Run>,
    pub menu: Vec<Run>,
    pub dialog_buttons: Vec<Run>,
    pub dialog_row: Option<Rc<dyn Fn(&mut State, usize)>>,
    pub query: String,
    pub filter: &'static str,
    pub library_tab: &'static str,
    pub library_query: String,
    pub downloads_tab: &'static str,
    pub downloads_query: String,
    pub stats_days: u32,
    pub local_songs: Vec<Song>,
    suggestion_list: Vec<String>,
    typing: u64,
    pub online: bool,
    pub update_url: String,
    pub media: Option<Media>,
    media_song: String,
    pub tray: Option<tray_icon::TrayIcon>,
    hidden: bool,
    tick: Timer,
    debounce: Timer,
    toast: Timer,
    covers: Timer,
    doze: Timer,
}

thread_local!(static STATE: RefCell<Option<State>> = const { RefCell::new(None) });

/// Runs `f` on the state; if it is already in use (an event raised from inside a handler), right after.
pub fn with(f: impl FnOnce(&mut State) + 'static) {
    STATE.with(|cell| match cell.try_borrow_mut() {
        Ok(mut state) => {
            if let Some(s) = state.as_mut() {
                f(s)
            }
        }
        Err(_) => Timer::single_shot(Duration::ZERO, move || with(f)),
    })
}

impl Host for State {
    fn parts(&mut self) -> (&mut Player, Arc<Core>) {
        (&mut self.player, self.core.clone())
    }
    fn runtime(&self) -> tokio::runtime::Handle {
        self.runtime.clone()
    }
    fn spawn<T: Send + 'static>(&mut self, work: impl std::future::Future<Output = T> + Send + 'static, then: impl FnOnce(&mut Self, T) + Send + 'static) {
        self.runtime.spawn(async move {
            let value = work.await;
            let _ = slint::invoke_from_event_loop(move || with(move |s| then(s, value)));
        });
    }
    fn player_changed(&mut self) {
        self.show_player();
    }
    fn notice(&mut self, message: String) {
        self.say(&message);
    }
}

pub fn clock(seconds: u64) -> String {
    if seconds >= 3600 {
        format!("{}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60)
    } else {
        format!("{}:{:02}", seconds / 60, seconds % 60)
    }
}

pub fn artists(song: &Song) -> String {
    song.artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ")
}

pub fn model<T: Clone + 'static>(list: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(list))
}

/// Replaces a list row by row, so the view keeps its place.
fn sync(model: &VecModel<Block>, rows: &[Row]) {
    for (i, row) in rows.iter().enumerate() {
        if i < model.row_count() {
            model.set_row_data(i, row.block.clone());
        } else {
            model.push(row.block.clone());
        }
    }
    while model.row_count() > rows.len() {
        model.remove(model.row_count() - 1);
    }
}

impl State {
    pub fn page(&self) -> &Page {
        self.stack.last().expect("there is always a page")
    }
    pub fn data(&mut self) -> &mut Data {
        &mut self.stack.last_mut().expect("there is always a page").d
    }

    pub fn say(&mut self, message: &str) {
        self.ui.set_toast(message.into());
        self.toast.start(TimerMode::SingleShot, Duration::from_millis(3500), || with(|s| s.ui.set_toast(SharedString::new())));
    }

    // ------------------------------------------------------------ navigation

    fn new_page(&mut self, route: Route) -> Page {
        self.next_page += 1;
        Page { id: self.next_page, route, d: Data::default(), scroll: 0.0 }
    }

    /// A sidebar entry: that page, with nothing behind it.
    pub fn navigate(&mut self, route: Route) {
        self.collapse();
        let page = self.new_page(route);
        self.stack = vec![page];
        self.enter();
        crate::pages::load(self);
    }

    pub fn open(&mut self, route: Route) {
        self.collapse();
        if self.page().route == route {
            return;
        }
        let scroll = self.ui.get_scroll();
        if let Some(top) = self.stack.last_mut() {
            top.scroll = scroll;
        }
        let page = self.new_page(route);
        self.stack.push(page);
        self.enter();
        crate::pages::load(self);
    }

    pub fn back(&mut self) {
        if self.expanded {
            return self.collapse();
        }
        if self.stack.len() > 1 {
            self.stack.pop();
            self.enter();
        }
    }

    /// The page again from the start, as "Refresh" does.
    pub fn reload(&mut self) {
        if let Some(top) = self.stack.last_mut() {
            top.d = Data::default();
        }
        self.render();
        crate::pages::load(self);
    }

    fn enter(&mut self) {
        self.close_menu();
        self.suggestion_list.clear();
        self.ui.set_suggestions(model(vec![]));
        let route = self.page().route.clone();
        let tab = self.stack.first().and_then(|p| TABS.iter().position(|t| *t == p.route)).unwrap_or(0);
        self.ui.set_tab(tab as i32);
        self.ui.set_can_go_back(self.stack.len() > 1);
        self.ui.set_search_text(
            match route {
                Route::Search => self.query.as_str(),
                Route::Library => self.library_query.as_str(),
                Route::Downloads => self.downloads_query.as_str(),
                _ => "",
            }
            .into(),
        );
        let scroll = self.page().scroll;
        self.ui.set_scroll(0.0);
        self.render();
        if scroll != 0.0 {
            Timer::single_shot(Duration::from_millis(30), move || with(move |s| s.ui.set_scroll(scroll)));
        }
        if route == Route::Search && self.query.is_empty() {
            self.ui.invoke_focus_search();
        }
    }

    pub fn render(&mut self) {
        let view = crate::pages::build(self);
        self.ui.set_heading(view.heading.into());
        self.ui.set_subheading(view.subheading.into());
        let (buttons, runs): (Vec<Btn>, Vec<Run>) = view.head.into_iter().unzip();
        self.head = runs;
        self.ui.set_head_buttons(model(buttons));
        self.ui.set_search_shown(!view.search_hint.is_empty());
        self.ui.set_search_hint(view.search_hint.into());
        self.ui.set_selecting(self.page().d.selecting);
        sync(&self.model, &view.rows);
        self.rows = view.rows;
    }

    // ------------------------------------------------------------ search box

    /// The search box in the top bar works from any page: typing takes you to Search.
    fn to_search(&mut self, text: &str) -> bool {
        if matches!(self.page().route, Route::Search | Route::Library | Route::Downloads) {
            return false;
        }
        self.navigate(Route::Search);
        self.ui.set_search_text(text.into());
        true
    }

    /// Clicking the search box opens Search (recent searches live there), except where it filters the page.
    fn search_focused(&mut self) {
        if !matches!(self.page().route, Route::Search | Route::Library | Route::Downloads) {
            self.navigate(Route::Search);
        }
    }

    pub fn search_edited(&mut self, text: String) {
        if !text.trim().is_empty() {
            self.to_search(&text);
        }
        match self.page().route {
            Route::Library => {
                self.library_query = text;
                return self.render();
            }
            Route::Downloads => {
                self.downloads_query = text;
                return self.render();
            }
            _ => {}
        }
        self.typing += 1;
        let typed = text.trim().to_string();
        if typed.is_empty() {
            self.query.clear();
            self.set_suggestions(vec![]);
            return self.reload();
        }
        let mine = self.typing;
        self.debounce.start(TimerMode::SingleShot, Duration::from_millis(180), move || {
            let typed = typed.clone();
            with(move |s| s.suggest(typed, mine))
        });
    }

    fn set_suggestions(&mut self, list: Vec<String>) {
        self.ui.set_suggestions(model(list.iter().map(SharedString::from).collect()));
        self.suggestion_list = list;
    }

    fn suggest(&mut self, typed: String, mine: u64) {
        let lower = typed.to_lowercase();
        let past: Vec<String> = self.core.store.data().searches.iter().filter(|q| q.to_lowercase().contains(&lower)).take(3).cloned().collect();
        let core = self.core.clone();
        self.spawn(async move { core.ytm.suggestions(&typed).await.unwrap_or_default() }, move |s, live| {
            if s.typing != mine {
                return;
            }
            let mut list = past;
            for q in live {
                if !list.contains(&q) {
                    list.push(q);
                }
            }
            list.truncate(8);
            s.set_suggestions(list);
        });
    }

    pub fn search(&mut self, query: String) {
        let query = query.trim().to_string();
        self.to_search(&query);
        self.typing += 1;
        self.debounce.stop();
        self.set_suggestions(vec![]);
        if self.page().route != Route::Search {
            return;
        }
        if !query.is_empty() {
            self.core.store.update(|d| {
                d.searches.retain(|q| !q.eq_ignore_ascii_case(&query));
                d.searches.insert(0, query.clone());
                d.searches.truncate(30);
            });
        }
        self.query = query;
        self.ui.set_search_text(self.query.as_str().into());
        self.ui.set_scroll(0.0);
        self.reload();
    }

    fn suggestion(&mut self, index: i32, go: bool) {
        let Some(text) = usize::try_from(index).ok().and_then(|i| self.suggestion_list.get(i).cloned()) else {
            return self.set_suggestions(vec![]);
        };
        if go {
            self.search(text);
        } else {
            self.ui.set_search_text(text.as_str().into());
            self.ui.invoke_focus_search();
            self.search_edited(text);
        }
    }

    // ------------------------------------------------------------ clicks on rows

    /// `which`: 0 the page, 1 the tabs of the full player, 2 the queue beside the player.
    fn act(&mut self, which: u8, block: i32, what: &str, index: i32, x: f32, y: f32) {
        let panel = which == 1;
        let rows = match which {
            1 => &self.panel_rows,
            2 => &self.side_rows,
            _ => &self.rows,
        };
        let Some(row) = rows.get(block as usize) else { return };
        match &row.act {
            Act::Song(song) => {
                let song = song.clone();
                self.act_song(song, what, index, x, y);
            }
            Act::Cards(cards) => {
                if let Some(card) = cards.get(index as usize).cloned() {
                    // A card shown as a line reports what a song's line would.
                    let what = match what {
                        "click" => "card",
                        "menu" => "card-menu",
                        "ctrl" | "shift" => "card-ctrl",
                        other => other,
                    };
                    crate::actions::card(self, card, what, x, y);
                }
            }
            Act::Buttons(runs) => {
                if let Some(r) = runs.get(index as usize).cloned() {
                    r(self);
                }
            }
            Act::Arrows(key, len) => {
                let (key, len) = (key.clone(), *len as i32);
                let fit = crate::pages::fit(self, panel) as i32;
                let offset = self.data().offsets.entry(key).or_insert(0);
                *offset = (*offset + if what == "left" { -fit } else { fit }).clamp(0, (len - fit).max(0));
                if panel {
                    self.show_panel();
                } else {
                    self.render();
                }
            }
            Act::Hero(items) => {
                // The big one is the first; the tiles are the ones after it.
                let tile = matches!(what, "tile" | "tile-menu");
                let Some(item) = items.get(if tile { index as usize + 1 } else { 0 }).cloned() else { return };
                let playing = item.song.as_ref().is_some_and(|x| self.player.song().is_some_and(|c| c.id == x.id));
                let what = match (what, index) {
                    ("tile-menu", _) | ("button", 1) => "card-menu",
                    _ => "card-play",
                };
                if playing && what == "card-play" {
                    player::toggle(self);
                } else {
                    crate::actions::card(self, CardRef::Item(item), what, x, y);
                }
            }
            Act::None => {}
        }
    }

    fn act_song(&mut self, r: SongRef, what: &str, delta: i32, x: f32, y: f32) {
        let Some(song) = r.songs.get(r.index).cloned() else { return };
        let queued = r.queued.is_some();
        match what {
            "click" if !queued && self.page().d.selecting => self.pick(&song.id, r.index),
            "click" => {
                self.data().anchor = r.index;
                (r.play)(self, r.index);
            }
            "ctrl" if !queued => self.pick(&song.id, r.index),
            "shift" if !queued => {
                let anchor = self.page().d.anchor.min(r.songs.len() - 1);
                self.data().selecting = true;
                for s in &r.songs[anchor.min(r.index)..=anchor.max(r.index)] {
                    self.data().picked.insert(s.id.clone());
                }
                self.render();
            }
            "hover" => crate::player::warm(self, &song),
            "menu" => crate::actions::song_menu(self, &song, Some(&r), x, y),
            "retry" => self.core.downloads.add(vec![song]),
            "drop" if delta != 0 => {
                if let Some(id) = r.owned {
                    crate::actions::move_in_playlist(self, id, r.index, delta);
                }
            }
            _ => {}
        }
    }

    pub fn pick(&mut self, id: &str, index: usize) {
        let d = self.data();
        if !d.picked.remove(id) {
            d.picked.insert(id.to_string());
        }
        d.anchor = index;
        d.selecting = true;
        self.render();
    }

    pub fn start_selection(&mut self) {
        self.data().selecting = true;
        self.render();
    }

    pub fn end_selection(&mut self) {
        let d = self.data();
        d.picked.clear();
        d.selecting = false;
        self.render();
    }

    /// Everything listed on this page: its songs, or its playlists.
    pub fn select_all(&mut self) {
        let mut all = Vec::new();
        for row in &self.rows {
            match &row.act {
                Act::Song(r) => all.extend(r.songs.get(r.index).map(|x| x.id.clone())),
                Act::Cards(cards) => {
                    for card in cards {
                        match card {
                            CardRef::Song(r) => all.extend(r.songs.get(r.index).map(|x| x.id.clone())),
                            CardRef::Item(i) if crate::actions::picking_playlists(self) => all.push(i.id.clone()),
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        if all.is_empty() {
            return;
        }
        let d = self.data();
        d.picked.extend(all);
        d.selecting = true;
        self.render();
    }

    // ------------------------------------------------------------ menu and dialog

    pub fn show_menu(&mut self, items: Vec<(Btn, Run)>, x: f32, y: f32) {
        let (buttons, runs): (Vec<Btn>, Vec<Run>) = items.into_iter().unzip();
        self.menu = runs;
        self.ui.set_menu_x(x);
        self.ui.set_menu_y(y);
        self.ui.set_menu(model(buttons));
    }

    pub fn close_menu(&mut self) {
        self.menu.clear();
        self.ui.set_menu(model(vec![]));
    }

    fn menu_pick(&mut self, index: i32) {
        let chosen = usize::try_from(index).ok().and_then(|i| self.menu.get(i).cloned());
        self.close_menu();
        if let Some(r) = chosen {
            r(self);
        }
    }

    pub fn close_dialog(&mut self) {
        self.dialog_buttons.clear();
        self.dialog_row = None;
        self.ui.set_dialog_open(false);
        self.ui.set_dialog_rows(model(vec![]));
    }

    // ------------------------------------------------------------ player

    pub fn show_player(&mut self) {
        let ui = &self.ui;
        let song = self.player.song().cloned();
        ui.set_has_song(song.is_some());
        if let Some(song) = &song {
            let by = artists(song);
            ui.set_song_title(song.title.as_str().into());
            ui.set_song_artist(by.as_str().into());
            ui.set_song_art(self.art(song).into());
            ui.set_length_seconds(song.duration_sec as f32);
            ui.set_length_text(clock(song.duration_sec as u64).into());
        }
        ui.set_playing(self.player.playing());
        ui.set_shuffle(self.player.shuffled);
        ui.set_repeat(self.player.repeat);
        self.show_side();
        self.show_position();

        if let (Some(media), Some(song)) = (&mut self.media, &song) {
            if self.media_song != song.id {
                self.media_song = song.id.clone();
                let cover = song.thumbnail.as_deref().filter(|t| t.starts_with("http"));
                let album = song.album.as_ref().map_or("", |a| a.title.as_str());
                media.song(&song.title, &artists(song), album, cover, song.duration_sec);
            }
            media.state(self.player.playing(), self.player.position_ms());
        }
        if let Some(tray) = &self.tray {
            let tip = song.as_ref().map_or("Relentless".to_string(), |s| format!("{} – {}", s.title, artists(s)));
            let _ = tray.set_tooltip(Some(tip.chars().take(100).collect::<String>()));
        }

        // The clock only runs while something plays: idle costs nothing.
        let busy = self.player.playing() || self.player.loading;
        if busy && !self.tick.running() {
            self.tick.start(TimerMode::Repeated, Duration::from_millis(250), || with(|s| s.on_tick()));
        } else if !busy {
            self.tick.stop();
        }
        if !busy && self.player.track.is_some() {
            self.doze.start(TimerMode::SingleShot, Duration::from_secs(20), || with(|s| player::sleep(s)));
        } else {
            self.doze.stop();
        }
        if self.expanded {
            self.load_panel();
        }
        self.render();
    }

    fn visible(&self) -> bool {
        !self.hidden && !self.ui.window().is_minimized()
    }

    fn on_tick(&mut self) {
        player::tick(self);
        if self.visible() {
            self.show_position();
            self.follow_lyrics();
        }
    }

    fn show_position(&mut self) {
        let ms = self.player.position_ms();
        self.ui.set_position(ms as f32 / 1000.0);
        let text = SharedString::from(clock(ms / 1000));
        if self.ui.get_position_text() != text {
            self.ui.set_position_text(text);
        }
        self.ui.set_buffering(self.player.buffering());
    }

    pub fn collapse(&mut self) {
        self.expanded = false;
        self.ui.set_expanded(false);
    }

    pub fn expand(&mut self, open: bool) {
        if !open {
            return self.collapse();
        }
        if self.player.song().is_none() {
            return;
        }
        self.expanded = true;
        self.panel_id += 1;
        self.ui.set_panel_id(self.panel_id);
        self.ui.set_expanded(true);
        self.load_panel();
    }

    pub fn open_panel(&mut self, panel: i32) {
        // The lyrics button on the bar also closes the lyrics.
        if self.expanded && self.panel == panel && panel == 1 {
            return self.collapse();
        }
        self.panel = panel;
        self.ui.set_panel(panel);
        self.expand(true);
    }

    pub fn load_panel(&mut self) {
        let Some(song) = self.player.song().cloned() else { return self.collapse() };
        if self.panel == 1 && self.lyrics_for != song.id {
            self.lyrics_for = song.id.clone();
            self.set_lyrics(None, "Looking for lyrics…");
            let core = self.core.clone();
            let id = song.id.clone();
            let dir = core.store.dir.join("lyrics");
            self.spawn(async move { lyrics::get(&core.ytm, &dir, &song).await }, move |s, found| {
                if s.lyrics_for == id {
                    s.set_lyrics(found, "No lyrics for this song");
                    s.follow_lyrics();
                }
            });
        } else if self.panel == 2 && self.related_for != song.id {
            self.related_for = song.id.clone();
            self.related.clear();
            self.related_busy = !song.id.starts_with("local:");
            if self.related_busy {
                let core = self.core.clone();
                let id = song.id.clone();
                self.spawn(async move { core.ytm.related(&song.id).await.unwrap_or_default() }, move |s, found| {
                    if s.related_for == id {
                        s.related = found;
                        s.related_busy = false;
                        s.show_panel();
                    }
                });
            }
        }
        self.show_panel();
    }

    /// The queue beside the player: what plays now and what follows.
    fn show_side(&mut self) {
        let rows = crate::pages::side(self);
        sync(&self.side_model, &rows);
        self.side_rows = rows;
    }

    /// The account in the sidebar and the count on Downloads.
    pub fn show_account(&mut self) {
        let account = self.core.store.account();
        let signed = account.signed_in();
        self.ui.set_signed_in(signed);
        self.ui.set_user_name(account.name.as_str().into());
        self.ui.set_user_handle(account.email.as_str().into());
        self.ui.set_user_avatar(if signed { account.avatar.as_str().into() } else { SharedString::new() });
        let done = self.core.store.data().downloads.values().filter(|d| d.done).count();
        self.ui.set_downloads_count(if done == 0 { SharedString::new() } else { done.to_string().into() });
    }

    pub fn show_panel(&mut self) {
        if self.panel != 1 {
            let rows = crate::pages::panel(self);
            sync(&self.panel_model, &rows);
            self.panel_rows = rows;
        }
    }

    fn set_lyrics(&mut self, found: Option<lyrics::Lyrics>, otherwise: &str) {
        self.lyric_now = None;
        let (lines, synced, source) = match found {
            Some(l) => (l.lines, l.synced, format!("Lyrics from {}", l.source)),
            None => (vec![], false, String::new()),
        };
        self.lyric_times = if synced { lines.iter().map(|l| l.time_ms).collect() } else { vec![] };
        let mut shown: Vec<Lyric> = lines
            .into_iter()
            .map(|l| Lyric { text: if l.text.is_empty() { if synced { "♪".into() } else { " ".into() } } else { l.text.into() }, current: false })
            .collect();
        if shown.is_empty() {
            shown.push(Lyric { text: otherwise.into(), current: false });
        }
        self.lyric_model.set_vec(shown);
        self.ui.set_synced(synced);
        self.ui.set_lyrics_source(source.into());
    }

    fn follow_lyrics(&mut self) {
        if !self.expanded || self.panel != 1 || self.lyric_times.is_empty() {
            return;
        }
        let at = self.player.position_ms() + 150;
        let now = self.lyric_times.partition_point(|t| *t <= at).checked_sub(1);
        if now == self.lyric_now {
            return;
        }
        for (index, current) in [(self.lyric_now, false), (now, true)] {
            if let Some((i, mut line)) = index.and_then(|i| Some((i, self.lyric_model.row_data(i)?))) {
                line.current = current;
                self.lyric_model.set_row_data(i, line);
            }
        }
        self.lyric_now = now;
    }

    // ------------------------------------------------------------ downloads

    pub fn read_marks(&mut self) {
        let progress = self.core.downloads.progress();
        let dir = &self.core.downloads.dir;
        self.marks = self
            .core
            .store
            .data()
            .downloads
            .iter()
            .map(|(id, d)| {
                let cover = d.done.then(|| dir.join(format!("{id}.jpg"))).filter(|p| p.exists());
                (id.clone(), Mark { done: d.done, failed: d.failed, cover, percent: progress.get(id).copied().unwrap_or(0) })
            })
            .collect();
    }

    fn downloads_changed(&mut self) {
        self.read_marks();
        self.show_account();
        self.render();
    }

    /// A downloaded song shows the cover saved with it, so it's there offline.
    pub fn art(&self, song: &Song) -> String {
        match self.marks.get(&song.id).and_then(|m| m.cover.as_ref()) {
            Some(path) => format!("file:{}", path.display()),
            None => song.thumbnail.clone().unwrap_or_default(),
        }
    }

    // ------------------------------------------------------------ window, tray and keys

    pub fn command(&mut self, command: Command) {
        match command {
            Command::Show => self.show_window(),
            Command::Toggle => player::toggle(self),
            Command::Play => player::set_playing(self, true),
            Command::Pause => player::set_playing(self, false),
            Command::Next => player::next(self),
            Command::Previous => player::previous(self),
            Command::SeekTo(ms) => player::seek(self, ms),
            Command::SeekBy(by) => {
                let to = (self.player.position_ms() as i64 + by).max(0) as u64;
                player::seek(self, to);
            }
            Command::Quit => self.quit(),
        }
    }

    pub fn show_window(&mut self) {
        self.hidden = false;
        self.ui.window().with_winit_window(|w| {
            w.set_visible(true);
            w.set_minimized(false);
            w.focus_window();
        });
        self.ui.window().request_redraw();
        self.show_position();
    }

    /// The close button: into the tray while music plays, otherwise the app ends.
    pub fn close_window(&mut self) {
        if self.player.playing() && self.core.store.settings().close_to_tray && self.tray.is_some() {
            self.hidden = true;
            self.ui.window().with_winit_window(|w| w.set_visible(false));
        } else {
            self.quit();
        }
    }

    pub fn quit(&mut self) {
        player::flush(self);
        self.player.track = None;
        self.tray = None;
        let _ = slint::quit_event_loop();
    }

    pub fn apply_theme(&mut self) {
        let dark = match self.core.store.settings().theme.as_str() {
            "light" => false,
            "dark" => true,
            _ => self.ui.window().with_winit_window(|w| w.theme() != Some(winit::window::Theme::Light)).unwrap_or(true),
        };
        self.ui.global::<Theme>().set_dark(dark);
    }

    /// Parts that need the window to exist.
    fn attach_window(&mut self) {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use winit::platform::windows::WindowExtWindows;
        let found = self.ui.window().with_winit_window(|w| {
            w.set_undecorated_shadow(true);
            let hwnd = match w.window_handle().map(|h| h.as_raw()) {
                Ok(RawWindowHandle::Win32(h)) => Some(h.hwnd.get()),
                _ => None,
            };
            (hwnd, w.scale_factor(), w.is_maximized())
        });
        if let Some((hwnd, scale, maximized)) = found {
            images::set_scale(scale as f32);
            self.ui.set_is_maximized(maximized);
            self.media = hwnd.and_then(|h| Media::new(h, |c| send(c)));
        }
        self.apply_theme();
    }

    fn connection(&mut self) {
        let online = platform::online();
        if online == self.online {
            return;
        }
        self.online = online;
        self.ui.set_notice(if online { "" } else { "You're offline. Downloads and your music files still play." }.into());
        if !online && self.core.store.settings().offline_to_downloads {
            self.navigate(Route::Downloads);
        } else if online && self.page().route != Route::Settings {
            self.reload();
        }
    }
}

/// A command from another thread (tray, media keys, a second copy being started).
pub fn send(command: Command) {
    let _ = slint::invoke_from_event_loop(move || with(move |s| s.command(command)));
}

pub fn start() -> Result<(), String> {
    // A copy with its own data folder (tests, trying a build) runs beside the installed one.
    if std::env::var_os("RELENTLESS_DATA").is_none() && !platform::single_instance("com.relentless.desktop", || send(Command::Show)) {
        return Ok(());
    }
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().map_err(|e| e.to_string())?;
    let _entered = runtime.enter();

    slint::BackendSelector::new().backend_name("winit".into()).renderer_name("software".into()).select().map_err(|e| e.to_string())?;
    let ui = App::new().map_err(|e| e.to_string())?;

    // Download progress arrives from other threads, a piece at a time: gathered into one update.
    let pending = Arc::new(AtomicBool::new(false));
    let core = Core::new(runtime.handle().clone(), move || {
        if !pending.swap(true, SeqCst) {
            let pending = pending.clone();
            let _ = slint::invoke_from_event_loop(move || {
                Timer::single_shot(Duration::from_millis(300), move || {
                    pending.store(false, SeqCst);
                    with(|s| s.downloads_changed());
                })
            });
        }
    })?;

    images::init(core.clone(), runtime.handle().clone(), || {
        with(|s| {
            if !s.covers.running() {
                s.covers.start(TimerMode::SingleShot, Duration::from_millis(60), || {
                    with(|s| {
                        let covers = s.ui.global::<Covers>();
                        covers.set_version(covers.get_version().wrapping_add(1));
                    })
                });
            }
        })
    });
    ui.global::<Covers>().on_get(|key, size, _| images::get(&key, size.max(1) as u32));

    let model_main: Rc<VecModel<Block>> = Rc::default();
    let model_panel: Rc<VecModel<Block>> = Rc::default();
    let model_side: Rc<VecModel<Block>> = Rc::default();
    let model_lyrics: Rc<VecModel<Lyric>> = Rc::default();
    ui.set_side_blocks(model_side.clone().into());
    ui.set_blocks(model_main.clone().into());
    ui.set_panel_blocks(model_panel.clone().into());
    ui.set_lyrics(model_lyrics.clone().into());

    let settings = core.store.settings();
    ui.set_volume(settings.volume);
    let mut player = Player::default();
    player.volume = settings.volume;

    let state = State {
        ui: ui.clone_strong(),
        core: core.clone(),
        runtime: runtime.handle().clone(),
        player,
        stack: vec![Page { id: 0, route: Route::Home, d: Data::default(), scroll: 0.0 }],
        next_page: 0,
        rows: vec![],
        model: model_main,
        panel_rows: vec![],
        panel_model: model_panel,
        side_rows: vec![],
        side_model: model_side,
        lyric_model: model_lyrics,
        lyric_times: vec![],
        lyric_now: None,
        lyrics_for: String::new(),
        related_for: String::new(),
        related: vec![],
        related_busy: false,
        panel: 0,
        panel_id: 0,
        expanded: false,
        show_earlier: false,
        marks: HashMap::new(),
        head: vec![],
        menu: vec![],
        dialog_buttons: vec![],
        dialog_row: None,
        query: String::new(),
        filter: "all",
        library_tab: "playlists",
        library_query: String::new(),
        downloads_tab: "songs",
        downloads_query: String::new(),
        stats_days: 7,
        local_songs: vec![],
        suggestion_list: vec![],
        typing: 0,
        online: true,
        update_url: String::new(),
        media: None,
        media_song: String::new(),
        tray: platform::tray(send),
        hidden: false,
        tick: Timer::default(),
        debounce: Timer::default(),
        toast: Timer::default(),
        covers: Timer::default(),
        doze: Timer::default(),
    };
    STATE.with(|s| *s.borrow_mut() = Some(state));

    connect(&ui);
    with(|s| {
        s.read_marks();
        s.show_account();
        s.apply_theme();
        s.navigate(Route::Home);
    });
    core.background();

    platform::center(&ui);
    ui.show().map_err(|e| e.to_string())?;
    Timer::single_shot(Duration::from_millis(50), || {
        with(|s| {
            s.attach_window();
            crate::actions::account_changed(s);
            crate::actions::check_update(s, false);
            s.connection();
        })
    });
    let watch = Timer::default();
    watch.start(TimerMode::Repeated, Duration::from_secs(5), || with(|s| s.connection()));

    slint::run_event_loop_until_quit().map_err(|e| e.to_string())?;
    STATE.with(|s| s.borrow_mut().take());
    Ok(())
}

fn connect(ui: &App) {
    ui.on_navigate(|tab| with(move |s| s.navigate(TABS.get(tab as usize).cloned().unwrap_or(Route::Home))));
    ui.on_go_back(|| with(|s| s.back()));
    ui.on_end_selection(|| with(|s| s.end_selection()));
    ui.on_select_all(|| with(|s| s.select_all()));
    ui.on_act(|b, what, i, x, y| with(move |s| s.act(0, b, &what, i, x, y)));
    ui.on_panel_act(|b, what, i, x, y| with(move |s| s.act(1, b, &what, i, x, y)));
    ui.on_side_act(|b, what, i, x, y| with(move |s| s.act(2, b, &what, i, x, y)));
    ui.on_head(|i| {
        with(move |s| {
            if let Some(r) = s.head.get(i as usize).cloned() {
                r(s)
            }
        })
    });
    ui.on_near_end(|| with(|s| crate::pages::more(s)));
    ui.on_search_focused(|| with(|s| s.search_focused()));
    ui.on_search_edited(|t| with(move |s| s.search_edited(t.into())));
    ui.on_search_accepted(|t| with(move |s| s.search(t.into())));
    ui.on_suggestion(|i, go| with(move |s| s.suggestion(i, go)));
    ui.on_update_open(|| with(|s| platform::open_url(&s.update_url)));
    ui.on_update_hide(|| with(|s| s.ui.set_update_text(SharedString::new())));
    // Cards are laid out to the width: lay them out again when it changes.
    ui.on_width_changed(|| {
        with(|s| {
            s.render();
            if s.expanded {
                s.show_panel();
            }
        })
    });

    ui.on_toggle_play(|| with(|s| player::toggle(s)));
    ui.on_next(|| with(|s| player::next(s)));
    ui.on_previous(|| with(|s| player::previous(s)));
    ui.on_toggle_shuffle(|| with(|s| player::toggle_shuffle(s)));
    ui.on_cycle_repeat(|| with(|s| player::cycle_repeat(s)));
    ui.on_toggle_theme(|| {
        with(|s| {
            let dark = s.ui.global::<Theme>().get_dark();
            s.core.store.update(|d| d.settings.theme = if dark { "light" } else { "dark" }.into());
            s.apply_theme();
            s.render();
        })
    });
    ui.on_sign_in(|| with(|s| crate::actions::sign_in(s)));
    ui.on_seek(|seconds| with(move |s| player::seek(s, (seconds.max(0.0) * 1000.0) as u64)));
    ui.on_set_volume(|v, done| {
        with(move |s| {
            s.player.set_volume(v);
            s.ui.set_volume(v);
            if done {
                s.core.store.update(|d| d.settings.volume = v);
            }
        })
    });
    ui.on_expand(|open| with(move |s| s.expand(open)));
    ui.on_open_panel(|p| with(move |s| s.open_panel(p)));
    ui.on_artist(|| {
        with(|s| {
            if let Some(id) = s.player.song().and_then(|song| song.artists.iter().find_map(|a| a.id.clone())) {
                s.open(Route::Artist(id));
            }
        })
    });
    ui.on_song_menu(|x, y| {
        with(move |s| {
            if let Some(song) = s.player.song().cloned() {
                crate::actions::song_menu(s, &song, None, x, y);
            }
        })
    });
    ui.on_lyric(|i| {
        with(move |s| {
            if let Some(ms) = s.lyric_times.get(i as usize).copied() {
                player::seek(s, ms);
                s.follow_lyrics();
            }
        })
    });

    ui.on_menu_pick(|i| with(move |s| s.menu_pick(i)));
    ui.on_dialog_row(|i| {
        with(move |s| {
            if let Some(r) = s.dialog_row.clone() {
                r(s, i as usize)
            }
        })
    });
    ui.on_dialog_button(|i| {
        with(move |s| {
            if let Some(r) = s.dialog_buttons.get(i as usize).cloned() {
                r(s)
            }
        })
    });

    ui.on_minimize(|| with(|s| s.ui.window().set_minimized(true)));
    ui.on_toggle_maximize(|| {
        with(|s| {
            s.ui.window().with_winit_window(|w| w.set_maximized(!w.is_maximized()));
        })
    });
    ui.on_close_window(|| with(|s| s.close_window()));
    ui.on_drag_window(|| {
        with(|s| {
            s.ui.window().with_winit_window(|w| w.drag_window());
        })
    });
    ui.on_resize_window(|edge| {
        use winit::window::ResizeDirection as To;
        let to = [To::West, To::East, To::North, To::South, To::NorthWest, To::NorthEast, To::SouthWest, To::SouthEast];
        with(move |s| {
            if let Some(direction) = to.get(edge as usize).copied() {
                s.ui.window().with_winit_window(|w| w.drag_resize_window(direction));
            }
        })
    });

    ui.window().on_close_requested(|| {
        with(|s| s.close_window());
        CloseRequestResponse::KeepWindowShown
    });
    ui.window().on_winit_window_event(|_, event| {
        use winit::event::WindowEvent as E;
        match event {
            E::Resized(_) => with(|s| {
                let maximized = s.ui.window().with_winit_window(|w| w.is_maximized()).unwrap_or(false);
                s.ui.set_is_maximized(maximized);
            }),
            E::ScaleFactorChanged { scale_factor, .. } => images::set_scale(*scale_factor as f32),
            E::ThemeChanged(_) => with(|s| s.apply_theme()),
            // Back from the taskbar: catch up with what happened meanwhile.
            E::Focused(true) | E::Occluded(false) => with(|s| s.show_position()),
            _ => {}
        }
        EventResult::Propagate
    });
}
