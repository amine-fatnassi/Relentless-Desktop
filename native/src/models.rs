use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ArtistRef {
    pub name: String,
    pub id: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AlbumRef {
    pub title: String,
    pub id: Option<String>,
}

/// One playable song or video. Files on this PC have ids starting with "local:".
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Song {
    pub id: String,
    pub title: String,
    pub artists: Vec<ArtistRef>,
    pub album: Option<AlbumRef>,
    pub duration_sec: u32,
    pub thumbnail: Option<String>,
    pub is_video: bool,
    pub explicit: bool,
}

impl Song {
    pub fn artist_key(&self) -> Option<String> {
        self.artists.first().map(|a| a.id.clone().unwrap_or_else(|| a.name.to_lowercase()))
    }
}

/// Anything a shelf, search or library list can show. `kind` is "song", "album", "playlist" or "artist".
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub kind: &'static str,
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub thumbnail: Option<String>,
    pub song: Option<Song>,
    /// A radio or mix: played rather than opened as a page.
    pub is_mix: bool,
    pub seed_video_id: Option<String>,
    pub params: Option<String>,
}

impl Item {
    pub fn of_song(song: Song) -> Item {
        Item {
            kind: "song",
            id: song.id.clone(),
            title: song.title.clone(),
            subtitle: song.artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", "),
            thumbnail: song.thumbnail.clone(),
            song: Some(song),
            ..Item::default()
        }
    }
    pub fn page(kind: &'static str, id: &str, title: &str, subtitle: &str, thumbnail: Option<String>) -> Item {
        Item { kind, id: id.into(), title: title.into(), subtitle: subtitle.into(), thumbnail, ..Item::default() }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Shelf {
    pub title: String,
    pub items: Vec<Item>,
    pub rows: bool,
    pub more: Option<String>,
}

#[derive(Serialize)]
pub struct HomeFeed {
    pub shelves: Vec<Shelf>,
    pub continuation: Option<String>,
}

#[derive(Serialize)]
pub struct SearchPage {
    pub items: Vec<Item>,
    pub next: Option<String>,
}

/// An album or playlist page.
#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CollectionPage {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub thumbnail: Option<String>,
    pub songs: Vec<Song>,
    pub playlist_id: Option<String>,
    /// The signed-in channel's own playlist: it can be edited.
    pub owned: bool,
    /// A playlist's entry ids by song: what YouTube needs to move or remove that song.
    pub set_ids: std::collections::HashMap<String, String>,
}

#[derive(Serialize)]
pub struct ArtistPage {
    pub id: String,
    pub name: String,
    pub thumbnail: Option<String>,
    pub songs: Vec<Song>,
    pub shelves: Vec<Shelf>,
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct NextResult {
    pub songs: Vec<Song>,
    pub continuation: Option<String>,
    pub lyrics_browse_id: Option<String>,
    pub related_id: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Channel {
    pub name: String,
    pub byline: Option<String>,
    pub email: Option<String>,
    pub avatar: Option<String>,
    pub auth_user: u32,
    pub data_sync_id: String,
}

/// "3:45" or "1:02:03" to seconds; 0 when unreadable.
pub fn parse_duration(text: Option<&str>) -> u32 {
    let Some(text) = text else { return 0 };
    let mut total = 0u32;
    for part in text.trim().split(':') {
        match part.parse::<u32>() {
            Ok(n) => total = total * 60 + n,
            Err(_) => return 0,
        }
    }
    total
}
