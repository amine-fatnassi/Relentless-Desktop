//! Menus, dialogs, playlists and the account.
use crate::app::{model, run, Act, CardRef, Route, Run, SongRef, State};
use crate::models::{Channel, CollectionPage, Item, Song};
use crate::player::{self, Host};
use crate::store::{now_ms, Account};
use crate::{signin, Btn, Cell};
use slint::{Image, SharedString, Timer};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

macro_rules! icons {
    ($name:expr; $($file:literal)*) => {
        match $name { $($file => Some(&include_bytes!(concat!("../ui/icons/", $file, ".svg"))[..]),)* _ => None }
    };
}

fn icon(name: &str) -> Image {
    thread_local!(static CACHE: RefCell<HashMap<String, Image>> = RefCell::default());
    CACHE.with(|c| {
        c.borrow_mut()
            .entry(name.to_string())
            .or_insert_with(|| {
                icons!(name; "add" "album" "check_circle" "close" "compact" "delete" "download" "history" "list" "more_h" "pause" "grid" "person" "play" "playlist" "queue_add" "queue_next" "radio" "retry" "search" "shuffle" "swap" "update")
                    .and_then(|svg| Image::load_from_svg_data(svg).ok())
                    .unwrap_or_default()
            })
            .clone()
    })
}

pub fn btn(text: &str, name: &str) -> Btn {
    Btn { text: text.into(), icon: icon(name), ..Default::default() }
}

pub fn primary(text: &str, name: &str) -> Btn {
    Btn { primary: true, ..btn(text, name) }
}

fn item(text: &str, name: &str, action: impl Fn(&mut State) + 'static) -> (Btn, Run) {
    (btn(text, name), run(action))
}

fn local(song: &Song) -> bool {
    song.id.starts_with("local:")
}

pub fn mark_played(s: &mut State, id: &str) {
    s.core.store.update(|d| d.played.insert(id.trim_start_matches("VL").into(), now_ms()));
}

pub fn download(s: &mut State, songs: Vec<Song>) {
    let songs: Vec<Song> = songs.into_iter().filter(|x| !local(x)).collect();
    if songs.is_empty() {
        return;
    }
    s.say(&if songs.len() > 1 { format!("Downloading {} songs", songs.len()) } else { "Downloading".into() });
    s.core.downloads.add(songs);
}

pub fn song_menu(s: &mut State, song: &Song, from: Option<&SongRef>, x: f32, y: f32) {
    let mut items = Vec::new();
    let a = song.clone();
    items.push(item("Play next", "queue_next", move |s| player::play_next(s, vec![a.clone()])));
    let a = song.clone();
    items.push(item("Add to queue", "queue_add", move |s| player::add_to_queue(s, vec![a.clone()])));
    if !local(song) {
        let a = song.clone();
        items.push(item("Start radio", "radio", move |s| player::play_radio(s, a.clone())));
        let a = song.clone();
        items.push(item("Add to playlist", "add", move |s| add_to_playlist(s, vec![a.clone()])));
        let a = song.clone();
        match s.marks.get(&song.id).filter(|m| !m.failed) {
            Some(m) => {
                let text = if m.done { "Remove download" } else { "Cancel download" };
                items.push(item(text, "delete", move |s| s.core.downloads.remove(std::slice::from_ref(&a.id))));
            }
            None => items.push(item("Download", "download", move |s| download(s, vec![a.clone()]))),
        }
    }
    if let Some(r) = from.filter(|r| r.queued.is_none()) {
        let (id, index) = (song.id.clone(), r.index);
        items.push(item("Select", "check_circle", move |s| s.pick(&id, index)));
    }
    if let Some(id) = song.artists.iter().find_map(|a| a.id.clone()) {
        items.push(item("Go to artist", "person", move |s| s.open(Route::Artist(id.clone()))));
    }
    if let Some(id) = song.album.as_ref().and_then(|a| a.id.clone()) {
        items.push(item("Go to album", "album", move |s| s.open(Route::Album(id.clone()))));
    }
    // Where the menu was opened decides what can also be removed.
    if let Some(index) = from.and_then(|r| r.queued) {
        if index != s.player.index {
            items.push(item("Remove from queue", "close", move |s| player::remove_from_queue(s, index)));
        }
    } else if let Some(playlist) = from.and_then(|r| r.owned.clone()) {
        let a = song.clone();
        items.push(item("Remove from playlist", "delete", move |s| remove_from_playlist(s, playlist.clone(), vec![a.id.clone()])));
    } else if from.is_none() {
        if let Some((playlist, set_ids)) = s.player.source.clone() {
            if set_ids.contains_key(&song.id) {
                let a = song.clone();
                items.push(item("Remove from playlist", "delete", move |s| {
                    let entries = set_ids.get(&a.id).map(|e| vec![(a.id.clone(), e.clone())]).unwrap_or_default();
                    save_removal(s, playlist.clone(), entries);
                }));
            }
        }
    }
    s.show_menu(items, x, y);
}

/// The songs picked on this page, in the order shown.
fn picked_songs(s: &State) -> Vec<Song> {
    let mut seen = HashSet::new();
    s.rows
        .iter()
        .flat_map(|r| match &r.act {
            Act::Song(x) => vec![x],
            Act::Cards(cards) => cards.iter().filter_map(|c| if let CardRef::Song(x) = c { Some(x) } else { None }).collect(),
            _ => vec![],
        })
        .filter_map(|x| x.songs.get(x.index))
        .filter(|x| s.page().d.picked.contains(&x.id) && seen.insert(x.id.clone()))
        .cloned()
        .collect()
}

/// On Library's playlists it's whole playlists that get picked; elsewhere, songs.
pub fn picking_playlists(s: &State) -> bool {
    s.page().route == Route::Library && s.library_tab == "playlists" && s.online && s.core.store.account().signed_in()
}

fn done_picking(s: &mut State) {
    let d = s.data();
    d.picked.clear();
    d.selecting = false;
    s.render();
}

/// What can be done with several picked songs, or several picked playlists.
pub fn selection(s: &State) -> Vec<(Btn, Run)> {
    let all = item("Select all", "check_circle", |s| s.select_all());
    let done = item("Done", "close", done_picking);
    if s.page().d.picked.is_empty() {
        return vec![all, done];
    }
    if picking_playlists(s) {
        let chosen = |s: &State| s.page().d.items.iter().filter(|i| s.page().d.picked.contains(&i.id)).cloned().collect::<Vec<Item>>();
        return vec![
            item("Play", "play", move |s| {
                let list = chosen(s);
                done_picking(s);
                with_songs(s, list, |s, _, songs| player::play(s, songs, 0));
            }),
            item("Download", "download", move |s| {
                for one in chosen(s) {
                    save_offline(s, one);
                }
                done_picking(s);
            }),
            item("Delete", "delete", move |s| {
                let ids = chosen(s).into_iter().map(|i| i.id).filter(|id| id != "LM").collect();
                delete_playlists(s, ids, false);
            }),
            all,
            done,
        ];
    }
    let mut buttons = vec![
        item("Play next", "queue_next", |s| {
            let songs = picked_songs(s);
            done_picking(s);
            player::play_next(s, songs);
        }),
        item("Queue", "queue_add", |s| {
            let songs = picked_songs(s);
            done_picking(s);
            player::add_to_queue(s, songs);
        }),
        item("Download", "download", |s| {
            let songs = picked_songs(s);
            done_picking(s);
            download(s, songs);
        }),
        item("Add to playlist", "add", |s| {
            let songs = picked_songs(s);
            done_picking(s);
            add_to_playlist(s, songs);
        }),
    ];
    match &s.page().route {
        Route::Playlist(id) if s.page().d.collection.as_ref().is_some_and(|c| c.owned) => {
            let id = id.clone();
            buttons.push(item("Remove", "delete", move |s| {
                let ids = s.page().d.picked.iter().cloned().collect();
                done_picking(s);
                remove_from_playlist(s, id.clone(), ids);
            }));
        }
        Route::Downloads if s.downloads_tab == "songs" => buttons.push(item("Remove", "delete", |s| {
            let ids: Vec<String> = s.page().d.picked.iter().cloned().collect();
            done_picking(s);
            s.core.downloads.remove(&ids);
        })),
        _ => {}
    }
    buttons.push(all);
    buttons.push(done);
    buttons
}

async fn collection_of(core: &crate::core::Core, item: &Item) -> Result<CollectionPage, String> {
    let page = if item.kind == "album" { core.ytm.album(&item.id).await } else { core.ytm.playlist(&item.id, 10).await };
    page.map_err(|e| e.message)
}

/// Fetches the songs of several playlists or albums, then does something with them all.
fn with_songs(s: &mut State, items: Vec<Item>, then: impl FnOnce(&mut State, Vec<Item>, Vec<Song>) + Send + 'static) {
    let core = s.core.clone();
    s.spawn(
        async move {
            let mut songs = Vec::new();
            for one in &items {
                songs.extend(collection_of(&core, one).await?.songs);
            }
            Ok::<_, String>((items, songs))
        },
        |s, result| match result {
            Ok((items, songs)) => then(s, items, songs),
            Err(e) => s.say(&e),
        },
    );
}

fn save_offline(s: &mut State, item: Item) {
    let core = s.core.clone();
    s.spawn(
        async move { (collection_of(&core, &item).await, item) },
        |s, (result, item)| match result {
            Ok(page) => {
                s.core.download_collection(&item.id, item.kind == "album", &page.title, &page.subtitle, page.thumbnail, page.songs);
                s.say(&format!("Downloading {}", page.title));
            }
            Err(e) => s.say(&e),
        },
    );
}

fn play_item(s: &mut State, item: Item, shuffled: bool) {
    if item.is_mix {
        return player::play_mix(s, item);
    }
    mark_played(s, &item.id);
    with_songs(s, vec![item], move |s, _, songs| if shuffled { player::shuffle_play(s, songs) } else { player::play(s, songs, 0) });
}

pub fn card(s: &mut State, card: CardRef, what: &str, x: f32, y: f32) {
    // Ctrl or Shift on something that can't be picked is an ordinary click.
    let pickable = matches!(card, CardRef::Song(_)) || picking_playlists(s);
    let what = if what == "card-ctrl" && !pickable { "card" } else { what };
    match card {
        CardRef::NewPlaylist => {
            if what == "card" {
                new_playlist(s, vec![]);
            }
        }
        CardRef::Saved(id) if what == "card" => s.open(Route::Saved(id)),
        CardRef::Group(name) if what == "card" => s.open(Route::Group(name)),
        CardRef::Artist(id) if what == "card" && !id.is_empty() => s.open(Route::Artist(id)),
        CardRef::Song(r) => {
            let Some(song) = r.songs.get(r.index).cloned() else { return };
            match what {
                "card" if s.page().d.selecting => s.pick(&song.id, r.index),
                "card-ctrl" => s.pick(&song.id, r.index),
                "card" | "card-play" => (r.play)(s, r.index),
                "card-menu" => song_menu(s, &song, Some(&r), x, y),
                _ => {}
            }
        }
        CardRef::Item(i) => match what {
            "card" | "card-ctrl" if s.page().d.selecting && picking_playlists(s) => s.pick(&i.id, 0),
            "card-ctrl" if picking_playlists(s) => s.pick(&i.id, 0),
            "card" => match (&i.song, i.kind) {
                (Some(song), _) => player::play_radio(s, song.clone()),
                _ if i.is_mix => player::play_mix(s, i),
                (_, "album") => s.open(Route::Album(i.id)),
                (_, "artist") => s.open(Route::Artist(i.id)),
                _ => s.open(Route::Playlist(i.id.trim_start_matches("VL").to_string())),
            },
            "card-play" => match i.song.clone() {
                Some(song) => player::play_radio(s, song),
                None => play_item(s, i, false),
            },
            "card-menu" => match &i.song {
                Some(song) => song_menu(s, &song.clone(), None, x, y),
                None if i.kind != "artist" && !i.is_mix => collection_menu(s, i, x, y),
                None => {}
            },
            _ => {}
        },
        _ => {}
    }
}

fn collection_menu(s: &mut State, i: Item, x: f32, y: f32) {
    let (a, b, c, d) = (i.clone(), i.clone(), i.clone(), i.clone());
    let mut items = vec![
        item("Play", "play", move |s| play_item(s, a.clone(), false)),
        item("Shuffle", "shuffle", move |s| play_item(s, b.clone(), true)),
        item("Add to queue", "queue_add", move |s| with_songs(s, vec![c.clone()], |s, _, songs| player::add_to_queue(s, songs))),
        item("Download", "download", move |s| save_offline(s, d.clone())),
    ];
    if i.kind == "playlist" && s.core.store.account().signed_in() && i.id != "LM" {
        items.push(item("Delete", "delete", move |s| delete_playlists(s, vec![i.id.clone()], false)));
    }
    s.show_menu(items, x, y);
}

// ---------------------------------------------------------------- dialogs

fn dialog(s: &mut State, title: &str, body: &str, input: bool, buttons: Vec<(Btn, Run)>) {
    let (shown, runs): (Vec<Btn>, Vec<Run>) = buttons.into_iter().unzip();
    s.close_menu();
    s.dialog_buttons = runs;
    s.dialog_row = None;
    s.ui.set_dialog_title(title.into());
    s.ui.set_dialog_body(body.into());
    s.ui.set_dialog_input(input);
    s.ui.set_dialog_text(SharedString::new());
    s.ui.set_dialog_rows(model(vec![]));
    s.ui.set_dialog_buttons(model(shown));
    s.ui.set_dialog_open(true);
}

fn cancel() -> (Btn, Run) {
    (btn("Cancel", ""), run(|s| s.close_dialog()))
}

fn confirm(s: &mut State, title: &str, body: &str, yes: &str, action: impl Fn(&mut State) + 'static) {
    let go = run(move |s| {
        s.close_dialog();
        action(s);
    });
    dialog(s, title, body, false, vec![cancel(), (Btn { danger: true, ..btn(yes, "") }, go)]);
}

pub fn clear_history(s: &mut State) {
    confirm(s, "Clear listening history?", "Stats and Recently played start over.", "Clear", |s| {
        s.core.store.clear_history();
        s.say("History cleared");
        s.render();
    });
}

// ---------------------------------------------------------------- playlists

/// Playlists changed: show it once YouTube has caught up (it can answer with the old page for a moment).
fn playlists_changed(s: &mut State) {
    let id = s.page().id;
    if matches!(s.page().route, Route::Library | Route::Playlist(_)) {
        Timer::single_shot(Duration::from_millis(1500), move || {
            crate::app::with(move |s| {
                if s.page().id == id {
                    s.reload();
                }
            })
        });
    }
}

/// A playlist edit running behind; says how it went.
fn edit(s: &mut State, work: impl std::future::Future<Output = Result<(), String>> + Send + 'static, done: String) {
    s.spawn(work, move |s, result| match result {
        Ok(()) => {
            if !done.is_empty() {
                s.say(&done);
            }
        }
        Err(e) => {
            s.say(&e);
            // What's on screen no longer matches YouTube.
            s.reload();
        }
    });
}

pub fn new_playlist(s: &mut State, songs: Vec<Song>) {
    let create = run(move |s| {
        let title = s.ui.get_dialog_text().trim().to_string();
        if title.is_empty() {
            return;
        }
        s.close_dialog();
        let ids: Vec<String> = songs.iter().map(|x| x.id.clone()).collect();
        let core = s.core.clone();
        let name = title.clone();
        s.spawn(async move { core.ytm.create_playlist(&name, ids).await.map_err(|e| e.message) }, move |s, result| match result {
            Ok(_) => {
                s.say(&format!("Created {title}"));
                playlists_changed(s);
            }
            Err(e) => s.say(&e),
        });
    });
    dialog(s, "New playlist", "", true, vec![cancel(), (primary("Create", ""), create)]);
}

pub fn add_to_playlist(s: &mut State, songs: Vec<Song>) {
    let songs: Vec<Song> = songs.into_iter().filter(|x| !local(x)).collect();
    if songs.is_empty() {
        return s.say("Files on this PC can't be added to YouTube Music");
    }
    if !s.core.store.account().signed_in() {
        return s.say("Sign in to use playlists");
    }
    let chosen: Rc<RefCell<HashSet<usize>>> = Rc::default();
    let lists: Rc<RefCell<Vec<Item>>> = Rc::default();
    let new = {
        let songs = songs.clone();
        run(move |s| new_playlist(s, songs.clone()))
    };
    let add = {
        let (chosen, lists, songs) = (chosen.clone(), lists.clone(), songs.clone());
        run(move |s| {
            let targets: Vec<String> = chosen.borrow().iter().filter_map(|i| lists.borrow().get(*i).map(|p| p.id.clone())).collect();
            if targets.is_empty() {
                return;
            }
            s.close_dialog();
            let ids: Vec<String> = songs.iter().map(|x| x.id.clone()).collect();
            let count = targets.len();
            let core = s.core.clone();
            let work = async move {
                for id in targets {
                    core.ytm.add_to_playlist(&id, ids.clone()).await.map_err(|e| e.message)?;
                }
                Ok(())
            };
            edit(s, work, format!("Added to {count} playlist{}", if count > 1 { "s" } else { "" }));
            playlists_changed(s);
        })
    };
    dialog(s, "Add to playlist", "Loading your playlists…", false, vec![(btn("New playlist", "add"), new), cancel(), (primary("Add", ""), add)]);

    let core = s.core.clone();
    s.spawn(async move { core.ytm.library("FEmusic_liked_playlists").await.map_err(|e| e.message) }, |s, result| {
        // The dialog may have been closed meanwhile.
        if s.ui.get_dialog_title() != "Add to playlist" || !s.ui.get_dialog_open() {
            return;
        }
        match result {
            Ok(items) => fill_picker(s, items),
            Err(e) => s.ui.set_dialog_body(e.into()),
        }
    });
    // The rows arrive later: they're handed over through these.
    PICKER.with(|p| *p.borrow_mut() = Some((chosen, lists)));
}

type Picker = (Rc<RefCell<HashSet<usize>>>, Rc<RefCell<Vec<Item>>>);
thread_local!(static PICKER: RefCell<Option<Picker>> = const { RefCell::new(None) });

fn fill_picker(s: &mut State, items: Vec<Item>) {
    let Some((chosen, lists)) = PICKER.with(|p| p.borrow().clone()) else { return };
    let played = s.core.store.data().played.clone();
    let mut mine: Vec<Item> = items.into_iter().filter(|i| !i.is_mix && i.id.trim_start_matches("VL") != "LM" && i.id.trim_start_matches("VL") != "SE").collect();
    mine.sort_by_key(|i| -played.get(i.id.trim_start_matches("VL")).copied().unwrap_or(0));
    s.ui.set_dialog_body(if mine.is_empty() { "No playlists yet." } else { "" }.into());
    *lists.borrow_mut() = mine;
    let draw = move |s: &mut State| {
        let rows: Vec<Cell> = lists
            .borrow()
            .iter()
            .enumerate()
            .map(|(i, p)| Cell {
                art: p.thumbnail.clone().unwrap_or_default().into(),
                title: p.title.as_str().into(),
                selected: chosen.borrow().contains(&i),
                ..Default::default()
            })
            .collect();
        s.ui.set_dialog_rows(model(rows));
    };
    let draw = Rc::new(draw);
    draw(s);
    let chosen = PICKER.with(|p| p.borrow().as_ref().map(|x| x.0.clone()));
    s.dialog_row = Some(Rc::new(move |s, i| {
        if let Some(chosen) = &chosen {
            let mut c = chosen.borrow_mut();
            if !c.remove(&i) {
                c.insert(i);
            }
        }
        draw(s);
    }));
}

pub fn add_suggestion(s: &mut State, playlist: String, song: Song) {
    let d = s.data();
    d.extra.retain(|x| x.id != song.id);
    if let Some(c) = &mut d.collection {
        c.songs.push(song.clone());
    }
    s.render();
    let core = s.core.clone();
    edit(s, async move { core.ytm.add_to_playlist(&playlist, vec![song.id]).await.map_err(|e| e.message) }, "Added".into());
    // Its entry id is only known to YouTube: load the playlist again.
    playlists_changed(s);
}

pub fn remove_from_playlist(s: &mut State, playlist: String, song_ids: Vec<String>) {
    let Some(page) = s.data().collection.as_mut() else { return };
    let entries: Vec<(String, String)> = song_ids.iter().filter_map(|id| Some((id.clone(), page.set_ids.get(id)?.clone()))).collect();
    page.songs.retain(|x| !song_ids.contains(&x.id));
    s.render();
    save_removal(s, playlist, entries);
}

fn save_removal(s: &mut State, playlist: String, entries: Vec<(String, String)>) {
    if entries.is_empty() {
        return;
    }
    let removed: HashSet<String> = entries.iter().map(|e| e.0.clone()).collect();
    s.core.store.update(|d| {
        for c in d.saved.iter_mut().filter(|c| c.id.trim_start_matches("VL") == playlist.trim_start_matches("VL")) {
            c.song_ids.retain(|x| !removed.contains(x));
        }
    });
    let core = s.core.clone();
    edit(s, async move { core.ytm.remove_from_playlist(&playlist, entries).await.map_err(|e| e.message) }, "Removed from playlist".into());
}

/// Dragged a row `delta` places: shown at once, saved behind.
pub fn move_in_playlist(s: &mut State, playlist: String, from: usize, delta: i32) {
    let Some(page) = s.data().collection.as_mut() else { return };
    let to = (from as i32 + delta).clamp(0, page.songs.len() as i32 - 1) as usize;
    if from >= page.songs.len() || to == from {
        return;
    }
    // Without its entry id YouTube can't be told, so don't show a move that won't be saved.
    let Some(set_id) = page.set_ids.get(&page.songs[from].id).cloned() else { return };
    let song = page.songs.remove(from);
    page.songs.insert(to, song);
    let before = page.songs.get(to + 1).and_then(|x| page.set_ids.get(&x.id)).cloned();
    s.render();
    let core = s.core.clone();
    edit(s, async move { core.ytm.move_in_playlist(&playlist, &set_id, before).await.map_err(|e| e.message) }, String::new());
}

pub fn delete_playlists(s: &mut State, ids: Vec<String>, leave: bool) {
    if ids.is_empty() {
        return;
    }
    let title = if ids.len() > 1 { format!("Delete {} playlists?", ids.len()) } else { "Delete playlist?".into() };
    let body = "Your own playlists are deleted from YouTube Music for good. Playlists by others only leave your library. Downloaded songs stay on this PC.";
    confirm(s, &title, body, "Delete", move |s| {
        done_picking(s);
        let (core, ids) = (s.core.clone(), ids.clone());
        let count = ids.len();
        let work = async move {
            for id in ids {
                core.delete_playlist(&id).await?;
            }
            Ok(())
        };
        edit(s, work, if count > 1 { format!("{count} playlists removed") } else { "Playlist removed".into() });
        if leave {
            s.back();
        }
        playlists_changed(s);
    });
}

// ---------------------------------------------------------------- folder, updates

pub fn choose_folder(s: &mut State) {
    let pick = rfd::AsyncFileDialog::new().set_title("Your music folder").pick_folder();
    s.spawn(pick, |s, folder| {
        let Some(folder) = folder else { return };
        let path = folder.path().to_string_lossy().into_owned();
        s.core.store.update(|d| d.settings.music_folder = Some(path));
        s.local_songs.clear();
        crate::pages::scan(s);
        s.render();
    });
}

pub fn check_update(s: &mut State, asked: bool) {
    let core = s.core.clone();
    s.spawn(async move { core.check_update().await }, move |s, result| match result {
        Ok(Some((version, url))) => {
            s.update_url = url;
            s.ui.set_update_text(format!("Version {version} is out").into());
        }
        Ok(None) if asked => s.say("You're up to date"),
        Err(e) if asked => s.say(&e),
        _ => {}
    });
}

// ---------------------------------------------------------------- account

/// At start and after signing in or out: the name, the channel question, and the pages again.
pub fn account_changed(s: &mut State) {
    s.show_account();
    let account = s.core.store.account();
    if !account.signed_in() {
        return;
    }
    if !account.channel_chosen {
        let core = s.core.clone();
        s.spawn(async move { core.ytm.channels().await }, |s, channels| match channels.len() {
            0 => {}
            1 => set_channel(s, &channels[0]),
            _ => channel_dialog(s, channels),
        });
    }
    if account.name.is_empty() {
        fetch_account(s);
    }
}

fn fetch_account(s: &mut State) {
    let core = s.core.clone();
    s.spawn(async move { core.ytm.account_info().await.ok().flatten() }, |s, info| {
        if let Some((name, email, avatar)) = info {
            s.core.store.update(|d| (d.account.name, d.account.email, d.account.avatar) = (name, email, avatar));
            s.show_account();
            s.render();
        }
    });
}

fn set_channel(s: &mut State, channel: &Channel) {
    s.core.store.update(|d| {
        let a = &mut d.account;
        (a.auth_user, a.data_sync_id, a.channel_chosen) = (channel.auth_user, channel.data_sync_id.clone(), true);
        a.name.clear();
        a.avatar.clear();
    });
    s.close_dialog();
    fetch_account(s);
    s.reload();
}

fn channel_dialog(s: &mut State, channels: Vec<Channel>) {
    let account = s.core.store.account();
    dialog(s, "Choose a channel", "Your library, likes and recommendations come from the channel you pick.", false, vec![cancel()]);
    let rows: Vec<Cell> = channels
        .iter()
        .map(|c| Cell {
            art: c.avatar.clone().unwrap_or_default().into(),
            title: c.name.as_str().into(),
            subtitle: [c.byline.clone(), c.email.clone()].into_iter().flatten().collect::<Vec<_>>().join(" · ").into(),
            round: true,
            selected: account.channel_chosen && c.auth_user == account.auth_user && c.data_sync_id == account.data_sync_id,
            ..Default::default()
        })
        .collect();
    s.ui.set_dialog_rows(model(rows));
    s.dialog_row = Some(Rc::new(move |s, i| {
        if let Some(c) = channels.get(i) {
            set_channel(s, c);
        }
    }));
}

pub fn choose_channel(s: &mut State) {
    let core = s.core.clone();
    s.spawn(async move { core.ytm.channels().await }, |s, channels| {
        if channels.is_empty() {
            s.say("No channels found");
        } else {
            channel_dialog(s, channels);
        }
    });
}

pub fn sign_in(s: &mut State) {
    thread_local!(static OPEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
    if OPEN.with(|o| o.replace(true)) {
        return;
    }
    let core = s.core.clone();
    s.spawn(
        async move {
            let Some(cookie) = signin::ask().await? else { return Ok(false) };
            let (visitor, data_sync) = core.ytm.api.session_info(&cookie).await;
            core.store.update(|d| {
                let visitor = visitor.unwrap_or_else(|| d.account.visitor_data.clone());
                d.account = Account { cookie, visitor_data: visitor, data_sync_id: data_sync.unwrap_or_default(), ..Default::default() };
            });
            Ok::<bool, String>(true)
        },
        |s, result| {
            OPEN.with(|o| o.set(false));
            match result {
                Ok(true) => {
                    account_changed(s);
                    s.reload();
                    s.show_window();
                }
                Ok(false) => {}
                Err(e) => s.say(&e),
            }
        },
    );
}

pub fn sign_out(s: &mut State) {
    confirm(s, "Sign out?", "Your downloads and history on this PC stay.", "Sign out", |s| {
        s.core.store.update(|d| d.account = Account { visitor_data: d.account.visitor_data.clone(), ..Default::default() });
        let pages = s.core.store.dir.join("pages");
        let _ = std::fs::remove_dir_all(&pages);
        let _ = std::fs::create_dir_all(&pages);
        let _ = std::fs::remove_dir_all(signin::profile());
        s.say("Signed out");
        s.show_account();
        s.reload();
    });
}
