//! Turns where the user is, and what has loaded, into the blocks on screen.
use crate::actions::{self, btn, primary};
use crate::app::{artists, clock, model, run, Act, CardRef, Data, Route, Row, Run, SongRef, State};
use crate::models::{ArtistRef, Item, Shelf, Song};
use crate::player::{self, Host};
use crate::store::{now_ms, SavedCollection};
use crate::{radio, Block, Btn, Cell};
use std::rc::Rc;

pub struct View {
    pub heading: String,
    pub subheading: String,
    pub head: Vec<(Btn, Run)>,
    pub search_hint: String,
    pub rows: Vec<Row>,
}

/// How many cards fit side by side.
pub fn fit(s: &State, panel: bool) -> usize {
    // The width of the list inside its margins: 24 each side on a page, 12 in the full player's tabs.
    let width = if panel { s.ui.get_panel_width() - 24.0 } else { s.ui.get_page_width() - 48.0 };
    (((width + 14.0) / 182.0) as usize).max(1)
}

type PlayFn = Rc<dyn Fn(&mut State, usize)>;

struct Out {
    rows: Vec<Row>,
    fit: usize,
    song_view: String,
    card_view: String,
    selecting: bool,
    /// Whole playlists can be picked here.
    playlists: bool,
    /// What the page lists, so it can offer the matching view buttons.
    has_songs: bool,
    has_grid: bool,
}

impl Out {
    fn new(fit: usize) -> Out {
        Out { rows: vec![], fit, song_view: "list".into(), card_view: "grid".into(), selecting: false, playlists: false, has_songs: false, has_grid: false }
    }
}

struct List {
    play: PlayFn,
    owned: Option<String>,
    numbered: bool,
}

impl List {
    fn of(play: PlayFn) -> List {
        List { play, owned: None, numbered: false }
    }
}

/// Plays the whole list from the song clicked.
fn in_order(songs: &Rc<Vec<Song>>) -> PlayFn {
    let songs = songs.clone();
    Rc::new(move |s, i| player::play(s, songs.to_vec(), i))
}

/// A song picked on its own starts its radio, as in the Android app.
fn with_radio(songs: &Rc<Vec<Song>>) -> PlayFn {
    let songs = songs.clone();
    Rc::new(move |s, i| {
        if let Some(song) = songs.get(i) {
            player::play_radio(s, song.clone());
        }
    })
}

impl Out {
    fn push(&mut self, block: Block, act: Act) {
        self.rows.push(Row { block, act });
    }

    fn buttons(&mut self, kind: i32, mut block: Block, buttons: Vec<(Btn, Run)>) {
        let (shown, runs): (Vec<Btn>, Vec<Run>) = buttons.into_iter().unzip();
        block.kind = kind;
        block.buttons = model(shown);
        self.push(block, Act::Buttons(runs));
    }

    fn heading(&mut self, title: &str, buttons: Vec<(Btn, Run)>) {
        self.buttons(0, Block { title: title.into(), ..Default::default() }, buttons);
    }

    fn actions(&mut self, buttons: Vec<(Btn, Run)>) {
        self.buttons(4, Block::default(), buttons);
    }

    fn chips<T: PartialEq + Clone + 'static>(&mut self, options: &[(T, String)], current: T, choose: impl Fn(&mut State, T) + 'static) {
        let choose = Rc::new(choose);
        let buttons = options
            .iter()
            .map(|(value, label)| {
                let (v, choose) = (value.clone(), choose.clone());
                (Btn { text: label.into(), on: *value == current, ..Default::default() }, run(move |s| choose(s, v.clone())))
            })
            .collect();
        self.buttons(5, Block::default(), buttons);
    }

    fn setting(&mut self, title: &str, hint: &str, buttons: Vec<(Btn, Run)>) {
        self.buttons(6, Block { title: title.into(), subtitle: hint.into(), ..Default::default() }, buttons);
    }

    fn switch(&mut self, title: &str, hint: &str, on: bool, toggle: Run) {
        let block = Block { kind: 6, title: title.into(), subtitle: hint.into(), switch: true, checked: on, ..Default::default() };
        self.push(block, Act::Buttons(vec![toggle]));
    }

    fn note(&mut self, text: &str) {
        self.push(Block { kind: 7, title: text.into(), ..Default::default() }, Act::None);
    }

    fn empty(&mut self, title: &str, subtitle: &str, buttons: Vec<(Btn, Run)>) {
        self.buttons(8, Block { title: title.into(), subtitle: subtitle.into(), ..Default::default() }, buttons);
    }

    fn loading(&mut self, count: usize) {
        for _ in 0..count {
            self.push(Block { kind: 11, ..Default::default() }, Act::None);
        }
    }

    fn songs(&mut self, s: &State, songs: Rc<Vec<Song>>, list: List, limit: usize) {
        let current = s.player.song().map(|x| x.id.as_str());
        let picked = &s.page().d.picked;
        let grid = self.song_view == "grid";
        let dense = self.song_view == "compact";
        let total = songs.len() as i32;
        let mut tiles = vec![];
        for (index, song) in songs.iter().take(limit).enumerate() {
            self.has_songs = true;
            let mut cell = song_cell(s, song);
            cell.current = current == Some(song.id.as_str());
            cell.selected = picked.contains(&song.id);
            cell.selecting = self.selecting;
            if list.numbered && !grid {
                cell.number = (index + 1).to_string().into();
            }
            let act = SongRef { songs: songs.clone(), index, play: list.play.clone(), owned: list.owned.clone(), queued: None };
            if grid {
                cell.playable = true;
                tiles.push((cell, CardRef::Song(act)));
                continue;
            }
            let draggable = list.owned.is_some() && !self.selecting;
            self.push(Block { kind: 1, cell, draggable, dense, offset: index as i32, span: total, ..Default::default() }, Act::Song(act));
        }
        self.cards_in_rows(tiles);
    }

    /// The banner at the top of Home: the first pick, and the rest as small tiles beside it.
    fn hero(&mut self, s: &State, picks: &[Item]) {
        let Some(item) = picks.first() else { return };
        let current = s.player.song().map(|x| x.id.as_str());
        let tag = match (&item.song, current) {
            (Some(song), Some(id)) if song.id == id => "Now Playing",
            (Some(_), _) => "Recently played",
            _ => "Featured",
        };
        let mut cell = item_cell(s, item);
        cell.note = tag.into();
        let on_it = tag == "Now Playing";
        let first = match (on_it, s.player.playing()) {
            (true, true) => actions::primary("Pause", "pause"),
            (true, false) => actions::primary("Play", "play"),
            _ => actions::primary("Play Now", "play"),
        };
        let others: Vec<Cell> = picks.iter().skip(1).map(|i| item_cell(s, i)).collect();
        let block = Block {
            kind: 12,
            title: item.title.as_str().into(),
            subtitle: item.subtitle.as_str().into(),
            cell,
            buttons: model(vec![first, btn("", "more_h")]),
            cards: model(others),
            ..Default::default()
        };
        self.push(block, Act::Hero(picks.to_vec()));
    }

    fn row_of_cards(&mut self, cards: Vec<(Cell, CardRef)>, offset: i32) {
        let (cells, refs): (Vec<Cell>, Vec<CardRef>) = cards.into_iter().unzip();
        self.push(Block { kind: 2, cards: model(cells), offset, ..Default::default() }, Act::Cards(refs));
    }

    /// Playlists, albums and artists: a grid, or one to a line.
    fn grid(&mut self, mut cards: Vec<(Cell, CardRef)>) {
        self.has_grid |= !cards.is_empty();
        // A tick box only where a click would tick it.
        for (cell, card) in &mut cards {
            cell.selecting = self.selecting && self.playlists && matches!(card, CardRef::Item(_) | CardRef::NewPlaylist);
        }
        if self.card_view != "list" {
            return self.cards_in_rows(cards);
        }
        for (mut cell, card) in cards {
            cell.note = Default::default();
            self.push(Block { kind: 1, cell, ..Default::default() }, Act::Cards(vec![card]));
        }
    }

    fn cards_in_rows(&mut self, mut cards: Vec<(Cell, CardRef)>) {
        while !cards.is_empty() {
            let rest = cards.split_off(cards.len().min(self.fit));
            self.row_of_cards(cards, 0);
            cards = rest;
        }
    }

    /// A titled shelf: songs as a list with "Play all", anything else as one row of cards with arrows.
    fn shelf(&mut self, s: &State, shelf: &Shelf) {
        if shelf.items.is_empty() {
            return;
        }
        let songs: Vec<Song> = shelf.items.iter().filter_map(|i| i.song.clone()).collect();
        let key = shelf.title.clone();
        if shelf.rows && songs.len() == shelf.items.len() {
            let songs = Rc::new(songs);
            let unfolded = s.page().d.unfolded.contains(&key);
            let all = songs.clone();
            let mut buttons = vec![(btn("Play all", ""), run(move |s| player::play(s, all.to_vec(), 0)))];
            if songs.len() > 5 {
                let key = key.clone();
                buttons.push((
                    btn(if unfolded { "Show less" } else { "Show all" }, ""),
                    run(move |s| {
                        let d = s.data();
                        if !d.unfolded.remove(&key) {
                            d.unfolded.insert(key.clone());
                        }
                        s.render();
                        if s.expanded {
                            s.show_panel();
                        }
                    }),
                ));
            }
            self.heading(&shelf.title, buttons);
            let limit = if unfolded { songs.len() } else { 5 };
            self.songs(s, songs.clone(), List::of(with_radio(&songs)), limit);
        } else {
            let arrows = shelf.items.len() > self.fit;
            self.push(Block { kind: 0, title: shelf.title.as_str().into(), checked: arrows, ..Default::default() }, Act::Arrows(key.clone(), shelf.items.len()));
            let offset = s.page().d.offsets.get(&key).copied().unwrap_or(0);
            self.row_of_cards(shelf.items.iter().map(|i| (item_cell(s, i), CardRef::Item(i.clone()))).collect(), offset);
        }
    }
}

fn song_cell(s: &State, song: &Song) -> Cell {
    let mark = s.marks.get(&song.id);
    let by = artists(song);
    Cell {
        art: s.art(song).into(),
        title: song.title.as_str().into(),
        subtitle: if song.explicit { format!("🅴 {by}") } else { by }.into(),
        note: if song.duration_sec > 0 { clock(song.duration_sec as u64) } else { String::new() }.into(),
        mark: mark.map_or(0, |m| if m.done { 1 } else if m.failed { 2 } else { 3 }),
        percent: mark.map_or(String::new(), |m| format!("{}%", m.percent)).into(),
        ..Default::default()
    }
}

fn item_cell(s: &State, item: &Item) -> Cell {
    Cell {
        art: item.song.as_ref().map(|x| s.art(x)).or_else(|| item.thumbnail.clone()).unwrap_or_default().into(),
        title: item.title.as_str().into(),
        subtitle: item.subtitle.as_str().into(),
        round: item.kind == "artist",
        playable: item.kind != "artist",
        selected: s.page().d.picked.contains(&item.id),
        ..Default::default()
    }
}

fn card_cell(art: String, title: &str, subtitle: &str, round: bool) -> Cell {
    Cell { art: art.into(), title: title.into(), subtitle: subtitle.into(), round, ..Default::default() }
}

fn matches(query: &str, text: &str) -> bool {
    query.is_empty() || text.to_lowercase().contains(&query.to_lowercase())
}

fn song_matches(query: &str, song: &Song) -> bool {
    matches(query, &format!("{} {}", song.title, artists(song)))
}

fn plural(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

/// Downloaded songs, newest first.
fn downloaded(s: &State) -> Vec<Song> {
    let mut list: Vec<(i64, Song)> = s.core.store.data().downloads.values().filter(|d| d.done).map(|d| (d.added_at, d.song.clone())).collect();
    list.sort_by_key(|x| -x.0);
    list.into_iter().map(|x| x.1).collect()
}

fn by_artist(songs: &[Song]) -> Vec<(String, Vec<Song>)> {
    let mut groups = std::collections::BTreeMap::<String, (String, Vec<Song>)>::new();
    for song in songs {
        let name = song.artists.first().map_or("Unknown artist".to_string(), |a| a.name.clone());
        groups.entry(name.to_lowercase()).or_insert_with(|| (name, vec![])).1.push(song.clone());
    }
    groups.into_values().collect()
}

fn group_cards(s: &State, songs: &[Song]) -> Vec<(Cell, CardRef)> {
    by_artist(songs)
        .into_iter()
        .map(|(name, list)| (card_cell(s.art(&list[0]), &name, &plural(list.len(), "song"), true), CardRef::Group(name)))
        .collect()
}

fn saved_progress(s: &State, c: &SavedCollection) -> (usize, usize, usize) {
    let found: Vec<_> = c.song_ids.iter().filter_map(|id| s.marks.get(id)).collect();
    let done = found.iter().filter(|m| m.done).count();
    let failed = found.iter().filter(|m| m.failed).count();
    (done, failed, found.len() - done - failed)
}

fn saved_cards(s: &State, mut list: Vec<SavedCollection>) -> Vec<(Cell, CardRef)> {
    let played = s.core.store.data().played.clone();
    list.sort_by_key(|c| -played.get(c.id.trim_start_matches("VL")).copied().unwrap_or(0));
    list.into_iter()
        .map(|c| {
            let (done, _, busy) = saved_progress(s, &c);
            let total = c.song_ids.len().max(1);
            let art = c.song_ids.iter().find_map(|id| s.marks.get(id)?.cover.as_ref().map(|p| format!("file:{}", p.display())));
            let art = if c.album { art.or(c.thumbnail.clone()) } else { c.thumbnail.clone().or(art) };
            let sub = if busy > 0 { format!("{} left", total - done) } else { plural(done, "song") };
            let mut cell = card_cell(art.unwrap_or_default(), &c.title, &sub, false);
            cell.mark = if busy > 0 { 3 } else if done == c.song_ids.len() { 1 } else { 0 };
            cell.percent = format!("{}%", done * 100 / total).into();
            (cell, CardRef::Saved(c.id))
        })
        .collect()
}

pub fn build(s: &State) -> View {
    let mut view = View { heading: String::new(), subheading: String::new(), head: vec![], search_hint: String::new(), rows: vec![] };
    let mut out = Out::new(fit(s, false));
    let settings_now = s.core.store.settings();
    out.song_view = settings_now.song_view;
    out.card_view = settings_now.card_view;
    out.selecting = s.page().d.selecting;
    out.playlists = actions::picking_playlists(s);
    let account = s.core.store.account();
    let route = s.page().route.clone();
    match &route {
        Route::Home => home(s, &mut view, &mut out),
        Route::Search => search(s, &mut view, &mut out),
        Route::Library => library(s, &mut view, &mut out),
        Route::Downloads => downloads(s, &mut view, &mut out),
        Route::Saved(id) => saved(s, id, &mut out),
        Route::Group(name) => {
            let songs: Vec<Song> = downloaded(s).into_iter().filter(|x| x.artists.first().map_or("Unknown artist", |a| &a.name) == name).collect();
            view.heading = name.clone();
            view.subheading = format!("{} downloaded", plural(songs.len(), "song"));
            let songs = Rc::new(songs);
            let all = songs.clone();
            view.head.push((primary("Play", "play"), run(move |s| player::play(s, all.to_vec(), 0))));
            out.songs(s, songs.clone(), List::of(in_order(&songs)), usize::MAX);
        }
        Route::Album(id) => collection(s, id, true, &mut out),
        Route::Playlist(id) => collection(s, id, false, &mut out),
        Route::Artist(_) => artist(s, &mut out),
        Route::Stats => stats(s, &mut view, &mut out),
        Route::Settings => settings(s, &mut view, &mut out, &account),
    }
    // Choosing several: the actions take the top, where they stay in view.
    let d = &s.page().d;
    if d.selecting {
        view.subheading = format!("{} selected", d.picked.len());
        view.head = actions::selection(s);
        if view.heading.is_empty() {
            view.heading = " ".into();
        }
    } else if out.has_songs || (out.has_grid && out.playlists) {
        view.head.push((btn("Select", "check_circle"), run(|s| s.start_selection())));
    }
    if out.has_songs {
        view.head.extend(views(&out.song_view, &[("list", "list"), ("compact", "compact"), ("grid", "grid")], |p, v| p.song_view = v));
    } else if out.has_grid {
        view.head.extend(views(&out.card_view, &[("grid", "grid"), ("list", "list")], |p, v| p.card_view = v));
    }
    view.rows = out.rows;
    view
}

/// The buttons that switch how things are listed.
fn views(current: &str, options: &[(&'static str, &str)], set: fn(&mut crate::store::Settings, String)) -> Vec<(Btn, Run)> {
    options
        .iter()
        .map(|&(value, icon)| {
            let button = Btn { on: current == value, ..btn("", icon) };
            let choose = run(move |s| {
                s.core.store.update(|d| set(&mut d.settings, value.into()));
                s.render();
            });
            (button, choose)
        })
        .collect()
}

fn refresh() -> (Btn, Run) {
    (btn("Refresh", "retry"), run(|s| s.reload()))
}

fn home(s: &State, view: &mut View, out: &mut Out) {
    let account = s.core.store.account();
    let d = &s.page().d;
    view.heading = "Home".into();
    view.subheading = if account.signed_in() {
        format!("Picked for {}", if account.name.is_empty() { "you" } else { &account.name })
    } else {
        "Sign in to see music picked for you".into()
    };
    if !account.signed_in() {
        view.head.push((primary("Sign in", "person"), run(actions::sign_in)));
    }
    view.head.push(refresh());

    let recent: Vec<Item> = s.core.recent(20).into_iter().map(Item::of_song).collect();
    let mut picks: Vec<Item> = recent.iter().take(5).cloned().collect();
    if let Some(song) = s.player.song() {
        picks.retain(|i| i.id != song.id);
        picks.insert(0, Item::of_song(song.clone()));
        picks.truncate(5);
    }
    if picks.is_empty() {
        picks = d.shelves.iter().flat_map(|shelf| shelf.items.iter()).filter(|i| i.kind != "artist").take(5).cloned().collect();
    }
    out.hero(s, &picks);
    let older: Vec<Item> = recent.into_iter().filter(|r| !picks.iter().any(|p| p.id == r.id)).collect();
    out.shelf(s, &Shelf { title: "Recently played".into(), items: older, rows: false, more: None });
    if !d.items.is_empty() {
        let played = s.core.store.data().played.clone();
        let mut items = d.items.clone();
        items.sort_by_key(|i| -played.get(i.id.trim_start_matches("VL")).copied().unwrap_or(0));
        items.truncate(16);
        out.shelf(s, &Shelf { title: "Your library".into(), items, rows: false, more: None });
    }
    if let Some(hits) = &d.hits {
        out.shelf(s, hits);
    }
    for shelf in &d.shelves {
        out.shelf(s, shelf);
    }
    if d.loading || d.more_busy {
        out.loading(3);
    }
    if let (Some(e), true) = (&d.error, d.shelves.is_empty()) {
        out.empty("Couldn't load your home", e, vec![refresh()]);
    }
}

fn search(s: &State, view: &mut View, out: &mut Out) {
    let d = &s.page().d;
    view.heading = "Search".into();
    view.search_hint = "Songs, albums, artists".into();
    if s.query.is_empty() {
        let past = s.core.store.data().searches.clone();
        if past.is_empty() {
            out.empty("Find any song", "Search by song, album or artist.", vec![]);
        } else {
            let clear = run(|s| {
                s.core.store.update(|d| d.searches.clear());
                s.render();
            });
            out.heading("Recent searches", vec![(btn("Clear all", ""), clear)]);
            for q in past.into_iter().take(6) {
                let (open, drop) = (q.clone(), q.clone());
                out.setting(
                    &q,
                    "",
                    vec![
                        (btn("", "search"), run(move |s| s.search(open.clone()))),
                        (
                            btn("", "close"),
                            run(move |s| {
                                s.core.store.update(|d| d.searches.retain(|x| *x != drop));
                                s.render();
                            }),
                        ),
                    ],
                );
            }
        }
        if !d.extra.is_empty() {
            out.heading("Recommended", vec![]);
            let songs = Rc::new(d.extra.clone());
            out.songs(s, songs.clone(), List::of(with_radio(&songs)), usize::MAX);
        }
        return;
    }
    if !s.online {
        // Offline, search looks through downloads and files on this PC.
        let found: Vec<Song> = downloaded(s).into_iter().chain(s.local_songs.iter().cloned()).filter(|x| song_matches(&s.query, x)).collect();
        if found.is_empty() {
            return out.empty("Nothing found", "Offline, search looks through your downloads and music files.", vec![]);
        }
        let songs = Rc::new(found);
        return out.songs(s, songs.clone(), List::of(in_order(&songs)), usize::MAX);
    }
    let filters = ["all", "songs", "videos", "albums", "artists", "playlists"].map(|f| (f, format!("{}{}", f[..1].to_uppercase(), &f[1..])));
    out.chips(&filters, s.filter, |s, f| {
        s.filter = f;
        s.ui.set_scroll(0.0);
        s.reload();
    });
    if d.loading {
        return out.loading(8);
    }
    if let Some(e) = &d.error {
        return out.empty("Search didn't work", e, vec![refresh()]);
    }
    if d.items.is_empty() {
        return out.empty("Nothing found", "Try other words, or check the spelling.", vec![]);
    }
    // YouTube's top result first, then everything in its own order.
    let mut items: &[Item] = &d.items;
    if s.filter == "all" {
        out.heading("Top result", vec![]);
        out.row_of_cards(vec![(item_cell(s, &items[0]), CardRef::Item(items[0].clone()))], 0);
        items = &items[1..];
    }
    let songs = Rc::new(items.iter().filter_map(|i| i.song.clone()).collect::<Vec<_>>());
    let rest: Vec<(Cell, CardRef)> = items.iter().filter(|i| i.song.is_none()).map(|i| (item_cell(s, i), CardRef::Item(i.clone()))).collect();
    if !songs.is_empty() {
        if s.filter == "all" {
            out.heading("Songs", vec![]);
        }
        out.songs(s, songs.clone(), List::of(with_radio(&songs)), usize::MAX);
    }
    if !rest.is_empty() {
        if s.filter == "all" {
            out.heading("More", vec![]);
        }
        out.grid(rest);
    }
    if d.more_busy {
        out.loading(2);
    }
}

fn library(s: &State, view: &mut View, out: &mut Out) {
    let account = s.core.store.account();
    let d = &s.page().d;
    view.heading = "Library".into();
    if !account.signed_in() {
        out.empty(
            "Your library lives here",
            "Sign in with your YouTube account to see your playlists, albums and liked songs.",
            vec![(primary("Sign in", "person"), run(actions::sign_in))],
        );
        let saved = s.core.store.data().saved.clone();
        if !saved.is_empty() {
            out.heading("Downloaded", vec![]);
            out.grid(saved_cards(s, saved));
        }
        return;
    }
    view.subheading = account.name.clone();
    view.search_hint = "Search your library".into();
    view.head.push((btn("New playlist", "add"), run(|s| actions::new_playlist(s, vec![]))));
    view.head.push(refresh());
    let tabs = [("playlists", "Playlists"), ("albums", "Albums"), ("artists", "Artists"), ("liked", "Liked songs"), ("history", "History")]
        .map(|(a, b)| (a, b.to_string()));
    out.chips(&tabs, s.library_tab, |s, t| {
        s.library_tab = t;
        s.ui.set_scroll(0.0);
        s.reload();
    });

    let offline_tab = !s.online && matches!(s.library_tab, "playlists" | "albums" | "artists");
    if offline_tab {
        let cards = if s.library_tab == "artists" {
            group_cards(s, &downloaded(s))
        } else {
            let album = s.library_tab == "albums";
            saved_cards(s, s.core.store.data().saved.iter().filter(|c| c.album == album).cloned().collect())
        };
        return out.grid(cards);
    }
    if d.loading {
        return out.loading(8);
    }
    if let Some(e) = &d.error {
        return out.empty("Couldn't load your library", e, vec![refresh()]);
    }
    let q = &s.library_query;
    if matches!(s.library_tab, "liked" | "history") {
        let songs = Rc::new(d.songs.iter().filter(|x| song_matches(q, x)).cloned().collect::<Vec<_>>());
        if songs.is_empty() {
            return out.empty("Nothing here yet", "", vec![]);
        }
        let (a, b) = (songs.clone(), songs.clone());
        let mut buttons = vec![
            (primary("Play", "play"), run(move |s| player::play(s, a.to_vec(), 0))),
            (btn("Shuffle", "shuffle"), run(move |s| player::shuffle_play(s, b.to_vec()))),
        ];
        if s.library_tab == "liked" {
            let all = d.songs.clone();
            buttons.push((
                btn("Download all", "download"),
                run(move |s| {
                    s.core.download_collection("LM", false, "Liked songs", "", all.first().and_then(|x| x.thumbnail.clone()), all.clone());
                    s.say("Downloading your liked songs");
                }),
            ));
        }
        out.actions(buttons);
        return out.songs(s, songs.clone(), List::of(in_order(&songs)), usize::MAX);
    }
    let played = s.core.store.data().played.clone();
    let mut items: Vec<&Item> = d.items.iter().filter(|i| matches(q, &format!("{} {}", i.title, i.subtitle))).collect();
    items.sort_by_key(|i| -played.get(i.id.trim_start_matches("VL")).copied().unwrap_or(0));
    let mut cards: Vec<(Cell, CardRef)> = vec![];
    if s.library_tab == "playlists" && q.is_empty() {
        cards.push((Cell { note: "create".into(), title: "Create playlist".into(), subtitle: "Start a new playlist".into(), ..Default::default() }, CardRef::NewPlaylist));
    }
    cards.extend(items.into_iter().map(|i| (item_cell(s, i), CardRef::Item(i.clone()))));
    if cards.is_empty() {
        return out.empty("Nothing here yet", "", vec![]);
    }
    out.grid(cards);
}

fn downloads(s: &State, view: &mut View, out: &mut Out) {
    let (all, saved) = {
        let data = s.core.store.data();
        let mut all: Vec<(i64, Song, u64, bool, bool)> = data.downloads.values().map(|d| (d.added_at, d.song.clone(), d.bytes, d.done, d.failed)).collect();
        all.sort_by_key(|x| -x.0);
        (all, data.saved.clone())
    };
    let q = &s.downloads_query;
    let done = all.iter().filter(|x| x.3).count();
    let size = all.iter().map(|x| x.2).sum::<u64>() / 1_048_576;
    let left = all.iter().filter(|x| !x.3 && !x.4).count();
    view.heading = "Downloads".into();
    view.subheading = format!("{} · {size} MB{}", plural(done, "song"), if left > 0 { format!(" · {left} downloading") } else { String::new() });
    view.search_hint = "Search downloads".into();
    let songs: Vec<Song> = all.iter().map(|x| x.1.clone()).filter(|x| song_matches(q, x)).collect();
    let saved: Vec<SavedCollection> = saved.into_iter().filter(|c| matches(q, &c.title)).collect();
    let tabs = [
        ("songs", format!("Songs {}", songs.len())),
        ("playlists", format!("Playlists {}", saved.iter().filter(|c| !c.album).count())),
        ("albums", format!("Albums {}", saved.iter().filter(|c| c.album).count())),
        ("artists", format!("Artists {}", by_artist(&songs).len())),
        ("pc", "On this PC".to_string()),
    ];
    out.chips(&tabs, s.downloads_tab, |s, t| {
        s.downloads_tab = t;
        s.data().picked.clear();
        s.ui.set_scroll(0.0);
        s.reload();
    });
    if s.downloads_tab == "pc" {
        let folder = s.core.store.settings().music_folder.unwrap_or_else(|| "Your Music folder".into());
        out.setting("Music folder", &folder, vec![(btn("Choose folder", ""), run(actions::choose_folder))]);
        let files = Rc::new(s.local_songs.iter().filter(|x| song_matches(q, x)).cloned().collect::<Vec<_>>());
        if s.page().d.loading && files.is_empty() {
            out.loading(6);
        } else if files.is_empty() {
            out.empty("No music files here", "Pick the folder where your music is.", vec![]);
        } else {
            out.songs(s, files.clone(), List::of(in_order(&files)), usize::MAX);
        }
    } else if all.is_empty() {
        out.empty("Nothing downloaded yet", "Songs you download play here without internet.", vec![]);
    } else if s.downloads_tab == "songs" {
        let songs = Rc::new(songs);
        out.songs(s, songs.clone(), List::of(in_order(&songs)), usize::MAX);
    } else if s.downloads_tab == "artists" {
        out.grid(group_cards(s, &songs));
    } else {
        let album = s.downloads_tab == "albums";
        let list: Vec<SavedCollection> = saved.into_iter().filter(|c| c.album == album).collect();
        if list.is_empty() {
            out.empty("Nothing here yet", "Use Download all on a playlist or album.", vec![]);
        } else {
            out.grid(saved_cards(s, list));
        }
    }
}

fn header(out: &mut Out, art: String, round: bool, title: &str, subtitle: &str, extra: &str, buttons: Vec<(Btn, Run)>) {
    let cell = Cell { art: art.into(), note: extra.into(), round, ..Default::default() };
    out.buttons(3, Block { title: title.into(), subtitle: subtitle.into(), cell, ..Default::default() }, buttons);
}

/// A downloaded playlist or album.
fn saved(s: &State, id: &str, out: &mut Out) {
    let found = s.core.store.data().saved.iter().find(|c| c.id == id).cloned();
    let Some(c) = found else { return out.empty("It's no longer downloaded", "", vec![]) };
    let songs: Vec<Song> = {
        let data = s.core.store.data();
        c.song_ids.iter().filter_map(|x| data.downloads.get(x).map(|d| d.song.clone())).collect()
    };
    let (done, failed, busy) = saved_progress(s, &c);
    let songs = Rc::new(songs);
    let (a, b, key) = (songs.clone(), songs.clone(), id.to_string());
    let mut buttons = vec![
        (
            primary("Play", "play"),
            run(move |s| {
                actions::mark_played(s, &key);
                player::play(s, a.to_vec(), 0)
            }),
        ),
        (btn("Shuffle", "shuffle"), run(move |s| player::shuffle_play(s, b.to_vec()))),
    ];
    if failed > 0 {
        let again: Vec<Song> = songs.iter().filter(|x| s.marks.get(&x.id).is_some_and(|m| m.failed)).cloned().collect();
        buttons.push((btn(&format!("Retry {failed}"), "retry"), run(move |s| s.core.downloads.add(again.clone()))));
    }
    let key = id.to_string();
    let cancel = busy > 0;
    buttons.push((
        btn(if cancel { "Cancel download" } else { "Remove download" }, "delete"),
        run(move |s| {
            s.core.collection_remove(&key, cancel);
            if !cancel {
                s.back();
            }
        }),
    ));
    let status = if busy > 0 { format!("{} songs left", c.song_ids.len() - done) } else { format!("{done} of {} downloaded", c.song_ids.len()) };
    header(out, c.thumbnail.clone().unwrap_or_default(), false, &c.title, &c.subtitle, &status, buttons);
    out.songs(s, songs.clone(), List::of(in_order(&songs)), usize::MAX);
}

fn collection(s: &State, id: &str, album: bool, out: &mut Out) {
    let d = &s.page().d;
    if d.loading {
        return out.loading(9);
    }
    let Some(page) = &d.collection else {
        return out.empty("Couldn't open it", d.error.as_deref().unwrap_or(""), vec![refresh()]);
    };
    let songs = Rc::new(page.songs.clone());
    let total: u64 = songs.iter().map(|x| x.duration_sec as u64).sum();
    let extra = format!("{}{}", plural(songs.len(), "song"), if total > 0 { format!(" · {}", clock(total)) } else { String::new() });

    let play: PlayFn = {
        let (songs, id) = (songs.clone(), id.to_string());
        let source = page.owned.then(|| (id.clone(), page.set_ids.clone()));
        Rc::new(move |s, i| {
            actions::mark_played(s, &id);
            player::play(s, songs.to_vec(), i);
            s.parts().0.source = source.clone();
        })
    };
    let (first, shuffled, queued, saving) = (play.clone(), songs.clone(), songs.clone(), songs.clone());
    let (key, title, subtitle, thumbnail) = (id.to_string(), page.title.clone(), page.subtitle.clone(), page.thumbnail.clone());
    let mut buttons = vec![
        (primary("Play", "play"), run(move |s| first(s, 0))),
        (btn("Shuffle", "shuffle"), run(move |s| player::shuffle_play(s, shuffled.to_vec()))),
        (btn("Queue", "queue_add"), run(move |s| player::add_to_queue(s, queued.to_vec()))),
        (
            btn("Download all", "download"),
            run(move |s| {
                s.core.download_collection(&key, album, &title, &subtitle, thumbnail.clone(), saving.to_vec());
                s.say(&format!("Downloading {title}"));
            }),
        ),
    ];
    if !album && s.core.store.account().signed_in() && id != "LM" {
        let key = id.to_string();
        buttons.push((btn("Delete", "delete"), run(move |s| actions::delete_playlists(s, vec![key.clone()], true))));
    }
    buttons.push(refresh());
    header(out, page.thumbnail.clone().unwrap_or_default(), false, &page.title, &page.subtitle, &extra, buttons);

    if songs.is_empty() {
        out.empty("No songs here yet", "", vec![]);
    } else {
        let list = List { play, owned: page.owned.then(|| id.to_string()), numbered: album };
        out.songs(s, songs.clone(), list, usize::MAX);
    }
    if !d.extra.is_empty() {
        out.heading("Suggestions", vec![]);
        for song in d.extra.iter().take(10) {
            let (listen, add, key) = (song.clone(), song.clone(), id.to_string());
            out.setting(
                &song.title,
                &artists(song),
                vec![
                    (btn("", "play"), run(move |s| player::play_radio(s, listen.clone()))),
                    (btn("Add", "add"), run(move |s| actions::add_suggestion(s, key.clone(), add.clone()))),
                ],
            );
        }
    }
}

fn artist(s: &State, out: &mut Out) {
    let d = &s.page().d;
    if d.loading {
        return out.loading(9);
    }
    let Some(page) = &d.artist else {
        return out.empty("Couldn't open this artist", d.error.as_deref().unwrap_or(""), vec![refresh()]);
    };
    let songs = Rc::new(page.songs.clone());
    let mut buttons = vec![];
    if let Some(first) = songs.first().cloned() {
        let all = songs.clone();
        buttons.push((primary("Play", "play"), run(move |s| player::play(s, all.to_vec(), 0))));
        buttons.push((btn("Radio", "radio"), run(move |s| player::play_radio(s, first.clone()))));
    }
    header(out, page.thumbnail.clone().unwrap_or_default(), true, &page.name, "Artist", "", buttons);
    if !songs.is_empty() {
        out.heading("Top songs", vec![]);
        out.songs(s, songs.clone(), List::of(in_order(&songs)), usize::MAX);
    }
    for shelf in &page.shelves {
        out.shelf(s, shelf);
    }
}

fn listened(ms: i64) -> String {
    let minutes = (ms + 30_000) / 60_000;
    if minutes < 60 {
        format!("{minutes} min")
    } else {
        format!("{} h {} min", minutes / 60, minutes % 60)
    }
}

fn bars(out: &mut Out, values: &[i64], left: &str, right: &str) {
    let max = values.iter().copied().max().unwrap_or(0).max(1) as f32;
    let heights = values.iter().map(|v| *v as f32 / max).collect();
    out.push(Block { kind: 10, values: model(heights), title: left.into(), subtitle: right.into(), ..Default::default() }, Act::None);
}

fn stats(s: &State, view: &mut View, out: &mut Out) {
    view.heading = "Stats".into();
    view.subheading = "From what you've played on this PC".into();
    let periods = [(7, "Week"), (30, "Month"), (365, "Year"), (0, "All time")].map(|(a, b)| (a, b.to_string()));
    out.chips(&periods, s.stats_days, |s, days| {
        s.stats_days = days;
        s.render();
    });
    let days = (s.stats_days > 0).then_some(s.stats_days);
    let st = radio::stats(&s.core.store.history(), days, now_ms());
    if st.plays == 0 {
        return out.empty("Nothing to count yet", "Play some music and come back.", vec![]);
    }
    let tiles = [
        (listened(st.total_ms), "Listened"),
        (st.plays.to_string(), "Plays"),
        (st.distinct_songs.to_string(), "Songs"),
        (st.distinct_artists.to_string(), "Artists"),
        (st.streak.to_string(), "Day streak"),
    ];
    let cells = tiles.map(|(value, label)| card_cell(String::new(), &value, label, false)).to_vec();
    out.push(Block { kind: 9, cards: model(cells), ..Default::default() }, Act::None);

    let day = |back: usize| (chrono::Local::now() - chrono::Duration::days(back as i64)).format("%-d %b").to_string();
    out.heading("By day", vec![]);
    bars(out, &st.by_day, &day(st.by_day.len().saturating_sub(1)), "Today");

    out.heading("Favourite artists", vec![]);
    let favourite: Vec<(Cell, CardRef)> = st
        .artists
        .iter()
        .take(out.fit)
        .map(|a| {
            let ArtistRef { name, id } = &a.artist;
            (card_cell(a.picture.clone().unwrap_or_default(), name, &listened(a.ms), true), CardRef::Artist(id.clone().unwrap_or_default()))
        })
        .collect();
    out.row_of_cards(favourite, 0);

    out.heading("Most played", vec![]);
    let songs = Rc::new(st.songs.iter().take(20).map(|x| x.song.clone()).collect::<Vec<_>>());
    out.songs(s, songs.clone(), List { play: in_order(&songs), owned: None, numbered: true }, usize::MAX);

    let peak = st.by_hour.iter().enumerate().max_by_key(|x| x.1).map_or(0, |x| x.0);
    out.heading("When you listen", vec![]);
    out.note(&format!("Most around {peak}:00"));
    bars(out, &st.by_hour, "0:00", "23:00");
}

fn settings(s: &State, view: &mut View, out: &mut Out, account: &crate::store::Account) {
    view.heading = "Settings".into();
    let p = s.core.store.settings();
    out.heading("Account", vec![]);
    if account.signed_in() {
        let name = if account.name.is_empty() { "Signed in" } else { &account.name };
        out.setting(name, &account.email, vec![(btn("Switch channel", "swap"), run(actions::choose_channel))]);
        out.setting("Sign out", "Also clears the sign-in window's cookies and storage", vec![(btn("Sign out", ""), run(actions::sign_out))]);
    } else {
        out.setting("Not signed in", "Sign in for your library, playlists and recommendations", vec![(primary("Sign in", "person"), run(actions::sign_in))]);
    }

    out.heading("Appearance", vec![]);
    let themes = ["system", "light", "dark"]
        .map(|t| {
            let b = Btn { text: format!("{}{}", t[..1].to_uppercase(), &t[1..]).into(), on: p.theme == t, ..Default::default() };
            let r = run(move |s| {
                s.core.store.update(|d| d.settings.theme = t.into());
                s.apply_theme();
                s.render();
            });
            (b, r)
        })
        .to_vec();
    out.setting("Theme", "", themes);

    let flip = |change: fn(&mut crate::store::Settings)| {
        run(move |s| {
            s.core.store.update(|d| change(&mut d.settings));
            s.render();
        })
    };
    out.heading("Playback", vec![]);
    out.switch("Data saver", "The smallest audio instead of the best", p.data_saver, flip(|x| x.data_saver = !x.data_saver));
    out.switch("Fresh radio", "Leaves out songs heard in the last 4 hours and spreads artists out", p.fresh_radio, flip(|x| x.fresh_radio = !x.fresh_radio));
    out.switch("Your music in radio", "Mixes in songs you often play together", p.own_in_radio, flip(|x| x.own_in_radio = !x.own_in_radio));
    out.switch("Keep playing when closed", "Closing the window while music plays hides it in the tray", p.close_to_tray, flip(|x| x.close_to_tray = !x.close_to_tray));
    out.switch("Open Downloads when offline", "Jumps to Downloads when the connection drops", p.offline_to_downloads, flip(|x| x.offline_to_downloads = !x.offline_to_downloads));

    out.heading("Storage", vec![]);
    out.switch("Keep listening history", "Used for Recently played, Stats and radio", p.keep_history, flip(|x| x.keep_history = !x.keep_history));
    out.setting("Music folder", p.music_folder.as_deref().unwrap_or("Your Music folder"), vec![(btn("Change", ""), run(actions::choose_folder))]);
    out.setting("Listening history", "Everything counted in Stats", vec![(btn("Clear", ""), run(actions::clear_history))]);
    out.setting(
        "Play cache",
        "Up to 512 MB of what you've listened to",
        vec![(
            btn("Clear", ""),
            run(|s| {
                s.core.streams.clear_cache();
                s.say("Cache cleared");
            }),
        )],
    );

    out.heading("About", vec![]);
    out.setting(
        &format!("Relentless for Windows {}", env!("CARGO_PKG_VERSION")),
        "GPL-3.0. Uses Slint, yt-dlp, QuickJS-ng and LRCLIB.",
        vec![(btn("Check for updates", "update"), run(|s| actions::check_update(s, true)))],
    );
}

/// "Up next" and "Related" in the full player.
pub fn panel(s: &State) -> Vec<Row> {
    let mut out = Out::new(fit(s, true));
    if s.panel == 0 {
        let queue = Rc::new(s.player.queue.clone());
        let from = if s.show_earlier { 0 } else { s.player.index.saturating_sub(1) };
        if from > 0 {
            let earlier = run(|s| {
                s.show_earlier = true;
                s.show_panel();
            });
            out.actions(vec![(btn(&format!("Show {} earlier", plural(from, "song")), "history"), earlier)]);
        }
        let play: PlayFn = Rc::new(player::skip_to);
        for (index, song) in queue.iter().enumerate().skip(from) {
            let mut cell = song_cell(s, song);
            cell.current = index == s.player.index;
            let act = SongRef { songs: queue.clone(), index, play: play.clone(), owned: None, queued: Some(index) };
            out.push(Block { kind: 1, cell, ..Default::default() }, Act::Song(act));
        }
    } else if s.related_busy {
        out.loading(6);
    } else if s.related.iter().all(|x| x.items.is_empty()) {
        out.empty("Nothing related", "", vec![]);
    } else {
        for shelf in &s.related {
            out.shelf(s, shelf);
        }
    }
    out.rows
}

/// The queue beside the player: the song playing and the ones after it.
pub fn side(s: &State) -> Vec<Row> {
    let mut out = Out::new(1);
    let queue = Rc::new(s.player.queue.clone());
    let play: PlayFn = Rc::new(player::skip_to);
    for (index, song) in queue.iter().enumerate().skip(s.player.index).take(40) {
        let mut cell = song_cell(s, song);
        cell.current = index == s.player.index;
        let act = SongRef { songs: queue.clone(), index, play: play.clone(), owned: None, queued: Some(index) };
        out.push(Block { kind: 1, cell, ..Default::default() }, Act::Song(act));
    }
    out.rows
}

// ---------------------------------------------------------------- loading

/// Runs a request for the page now on top; its answer goes to that page even if the user has moved on.
fn fetch<T: Send + 'static>(s: &mut State, work: impl std::future::Future<Output = Result<T, crate::innertube::Error>> + Send + 'static, apply: impl FnOnce(&mut Data, T) + Send + 'static) {
    let id = s.page().id;
    s.spawn(work, move |s, result| {
        let top = s.page().id == id;
        let Some(page) = s.stack.iter_mut().find(|p| p.id == id) else { return };
        match result {
            Ok(value) => apply(&mut page.d, value),
            Err(e) => page.d.error = Some(e.message),
        }
        page.d.loading = false;
        if top {
            s.render();
        }
    });
}

pub fn load(s: &mut State) {
    let core = s.core.clone();
    let signed_in = core.store.account().signed_in();
    match s.page().route.clone() {
        Route::Home => {
            s.data().loading = true;
            let c = core.clone();
            fetch(s, async move { c.ytm.home(None).await }, |d, feed| {
                d.shelves = feed.shelves;
                d.next = feed.continuation;
            });
            // These two are extras: when they fail, home simply goes without them.
            let c = core.clone();
            let id = s.page().id;
            s.spawn(async move { c.ytm.todays_hits().await.ok().flatten() }, move |s, hits| {
                if let Some(page) = s.stack.iter_mut().find(|p| p.id == id) {
                    page.d.hits = hits;
                    s.render();
                }
            });
            if signed_in {
                let c = core.clone();
                s.spawn(async move { c.ytm.library("FEmusic_liked_playlists").await.unwrap_or_default() }, move |s, items| {
                    if let Some(page) = s.stack.iter_mut().find(|p| p.id == id) {
                        page.d.items = items;
                        s.render();
                    }
                });
            }
        }
        Route::Search => {
            if s.query.is_empty() {
                // Songs recommended from what was played last.
                let Some(seed) = core.recent(1).into_iter().next().filter(|x| !x.id.starts_with("local:")) else { return };
                let request = crate::core::Radio {
                    video_id: Some(seed.id.clone()),
                    playlist_id: Some(format!("RDAMVM{}", seed.id)),
                    in_queue: vec![seed.id.clone()],
                    seed: Some(seed),
                    ..Default::default()
                };
                fetch(s, async move { Ok(core.radio(request).await.map(|q| q.songs).unwrap_or_default()) }, |d, songs| {
                    d.extra = songs.into_iter().take(10).collect();
                });
            } else if s.online {
                s.data().loading = true;
                let (query, filter) = (s.query.clone(), s.filter);
                fetch(s, async move { core.ytm.search(&query, filter).await }, move |d, page| {
                    d.items = page.items;
                    d.next = page.next.filter(|_| filter != "all");
                });
            }
        }
        Route::Library => {
            if !signed_in {
                return;
            }
            let tab = s.library_tab;
            if !s.online && matches!(tab, "playlists" | "albums" | "artists") {
                return;
            }
            s.data().loading = true;
            match tab {
                "liked" => fetch(s, async move { core.ytm.playlist("LM", 30).await }, |d, page| d.songs = page.songs),
                "history" => fetch(s, async move { core.ytm.history().await }, |d, songs| d.songs = songs),
                _ => {
                    let id = match tab {
                        "albums" => "FEmusic_liked_albums",
                        "artists" => "FEmusic_library_corpus_artists",
                        _ => "FEmusic_liked_playlists",
                    };
                    fetch(s, async move { core.ytm.library(id).await }, |d, items| d.items = items);
                }
            }
            s.render();
            return;
        }
        Route::Downloads => {
            if s.downloads_tab == "pc" || !s.online {
                scan(s);
            }
        }
        Route::Album(id) => {
            s.data().loading = true;
            fetch(s, async move { core.ytm.album(&id).await }, |d, page| d.collection = Some(page));
        }
        Route::Playlist(id) => {
            s.data().loading = true;
            let pages = if id == "LM" { 30 } else { 10 };
            let page_id = s.page().id;
            let c = core.clone();
            s.spawn(async move { c.ytm.playlist(&id, pages).await.map_err(|e| e.message) }, move |s, result| {
                let Some(page) = s.stack.iter_mut().find(|p| p.id == page_id) else { return };
                page.d.loading = false;
                match result {
                    Ok(found) => {
                        let suggest = found.owned && found.id != "LM";
                        let have: Vec<String> = found.songs.iter().map(|x| x.id.clone()).collect();
                        let key = found.id.clone();
                        page.d.collection = Some(found);
                        if suggest {
                            let core = s.core.clone();
                            s.spawn(async move { core.ytm.playlist_suggestions(&key, have).await.unwrap_or_default() }, move |s, songs| {
                                if let Some(page) = s.stack.iter_mut().find(|p| p.id == page_id) {
                                    page.d.extra = songs;
                                    s.render();
                                }
                            });
                        }
                    }
                    Err(e) => page.d.error = Some(e),
                }
                s.render();
            });
        }
        Route::Artist(id) => {
            s.data().loading = true;
            fetch(s, async move { core.ytm.artist(&id).await }, |d, page| d.artist = Some(page));
        }
        _ => return,
    }
    s.render();
}

/// Reads the music folder again.
pub fn scan(s: &mut State) {
    let folder = s.core.store.settings().music_folder.map(std::path::PathBuf::from).or_else(crate::platform::music_folder);
    let Some(folder) = folder else { return };
    let core = s.core.clone();
    s.data().loading = s.local_songs.is_empty();
    let id = s.page().id;
    s.spawn(async move { tokio::task::spawn_blocking(move || core.local.scan(&folder)).await.unwrap_or_default() }, move |s, songs| {
        s.local_songs = songs;
        if let Some(page) = s.stack.iter_mut().find(|p| p.id == id) {
            page.d.loading = false;
        }
        s.render();
    });
}

/// The end of a long page is near: bring the next part.
pub fn more(s: &mut State) {
    let route = s.page().route.clone();
    let d = &s.page().d;
    if d.more_busy || d.loading || !matches!(route, Route::Home | Route::Search) {
        return;
    }
    let Some(token) = d.next.clone() else { return };
    s.data().more_busy = true;
    let core = s.core.clone();
    let id = s.page().id;
    if route == Route::Home {
        s.spawn(async move { core.ytm.home(Some(token)).await.ok() }, move |s, feed| {
            let Some(page) = s.stack.iter_mut().find(|p| p.id == id) else { return };
            page.d.more_busy = false;
            page.d.next = None;
            if let Some(feed) = feed {
                page.d.next = feed.continuation;
                page.d.shelves.extend(feed.shelves);
            }
            s.render();
        });
    } else {
        s.spawn(async move { core.ytm.search_more(&token).await.ok() }, move |s, found| {
            let Some(page) = s.stack.iter_mut().find(|p| p.id == id) else { return };
            page.d.more_busy = false;
            page.d.next = None;
            if let Some(found) = found.filter(|f| !f.items.is_empty()) {
                page.d.next = found.next;
                page.d.items.extend(found.items);
            }
            s.render();
        });
    }
}
