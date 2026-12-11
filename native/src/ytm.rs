//! The YouTube Music operations the app uses. Ported from the Android app's YouTubeMusic.kt (from Prism, GPL-3.0-or-later).
use crate::innertube::{fail, InnerTube, Result};
use crate::json::J;
use crate::models::*;
use crate::parser;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

pub fn search_params(filter: &str) -> Option<&'static str> {
    Some(match filter {
        "songs" => "EgWKAQIIAWoMEA4QChADEAQQCRAF",
        "videos" => "EgWKAQIQAWoMEA4QChADEAQQCRAF",
        "albums" => "EgWKAQIYAWoMEA4QChADEAQQCRAF",
        "artists" => "EgWKAQIgAWoMEA4QChADEAQQCRAF",
        "playlists" => "EgeKAQQoAEABagwQDhAKEAMQBBAJEAU=",
        _ => return None,
    })
}

fn songs_in(root: &Value) -> Vec<Song> {
    root.find_all("musicResponsiveListItemRenderer").into_iter().filter_map(|r| parser::responsive(r)?.song).collect()
}

fn set_ids_in(root: &Value) -> HashMap<String, String> {
    root.find_all("musicResponsiveListItemRenderer")
        .into_iter()
        .filter_map(|r| Some((r.s("/playlistItemData/videoId")?.into(), r.s("/playlistItemData/playlistSetVideoId")?.into())))
        .collect()
}

fn next_token(res: &Value) -> Option<String> {
    res.find_all("continuationItemRenderer")
        .first()
        .and_then(|r| r.find("continuationCommand")?.s("/token"))
        .map(Into::into)
        .or_else(|| res.get("continuationContents").and_then(parser::continuation))
}

fn unique<T>(list: Vec<T>, key: impl Fn(&T) -> String) -> Vec<T> {
    let mut seen = HashSet::new();
    list.into_iter().filter(|x| seen.insert(key(x))).collect()
}

fn bare(id: &str) -> &str {
    id.strip_prefix("VL").unwrap_or(id)
}

fn check(res: &Value, what: &str) -> Result<()> {
    match res.s("/status") {
        Some(s) if s != "STATUS_SUCCEEDED" => Err(fail(
            res.find("addToToastAction").and_then(|a| a.find("text")).and_then(|t| t.text("")).unwrap_or_else(|| what.into()),
        )),
        _ => Ok(()),
    }
}

pub struct YtMusic {
    pub api: Arc<InnerTube>,
    last_hits: Mutex<Option<Shelf>>,
}

impl YtMusic {
    pub fn new(api: Arc<InnerTube>) -> YtMusic {
        YtMusic { api, last_hits: Mutex::new(None) }
    }

    async fn browse(&self, browse_id: &str) -> Result<Value> {
        let body = json!({ "browseId": browse_id });
        match self.api.post("browse", body.clone(), "").await {
            // Signed in, a public page can be "not found" for the account while it opens signed out.
            Err(e) if e.code == 404 => self.api.post_anonymous("browse", body, "", false).await.map_err(|_| e),
            other => other,
        }
    }

    async fn continue_browse(&self, token: &str) -> Result<Value> {
        let query = format!("&ctoken={token}&continuation={token}&type=next");
        self.api.post("browse", json!({ "continuation": token }), &query).await
    }

    pub async fn home(&self, continuation: Option<String>) -> Result<HomeFeed> {
        let res = match &continuation {
            None => self.browse("FEmusic_home").await?,
            Some(t) => self.continue_browse(t).await?,
        };
        let scope = res.get("continuationContents").or_else(|| res.get("contents"));
        Ok(HomeFeed { shelves: parser::shelves(&res), continuation: scope.and_then(parser::continuation) })
    }

    /// "Today's hits" is a shelf of the signed-out US home, where YouTube swaps shelves from one request to the next.
    pub async fn todays_hits(&self) -> Result<Option<Shelf>> {
        for _ in 0..10 {
            let res = self.api.post_anonymous("browse", json!({ "browseId": "FEmusic_home" }), "", true).await?;
            if let Some(s) = parser::shelves(&res).into_iter().find(|s| s.title.eq_ignore_ascii_case("Today's hits")) {
                *self.last_hits.lock().unwrap() = Some(s.clone());
                return Ok(Some(s));
            }
        }
        Ok(self.last_hits.lock().unwrap().clone())
    }

    fn search_page(res: Value) -> SearchPage {
        // The top result is a card of its own, not a row.
        let top = res.find("musicCardShelfRenderer").and_then(parser::card);
        let rows = res.find_all("musicResponsiveListItemRenderer").into_iter().filter_map(parser::responsive);
        let mut items = unique(top.into_iter().chain(rows).collect(), |i: &Item| i.id.clone());
        // The rows under a top-result artist often leave the artist out.
        if let Some(artist) = items.first().filter(|i| i.kind == "artist").map(|i| ArtistRef { name: i.title.clone(), id: Some(i.id.clone()) }) {
            for item in &mut items {
                if let Some(song) = item.song.as_mut().filter(|s| s.artists.is_empty()) {
                    song.artists = vec![artist.clone()];
                    item.subtitle = artist.name.clone();
                }
            }
        }
        SearchPage { items, next: parser::continuation(&res) }
    }

    pub async fn search(&self, query: &str, filter: &str) -> Result<SearchPage> {
        let mut body = json!({ "query": query });
        if let Some(p) = search_params(filter) {
            body["params"] = json!(p);
        }
        Ok(Self::search_page(self.api.post_anonymous("search", body, "", false).await?))
    }

    pub async fn search_more(&self, token: &str) -> Result<SearchPage> {
        let query = format!("&ctoken={token}&continuation={token}&type=next");
        Ok(Self::search_page(self.api.post_anonymous("search", json!({}), &query, false).await?))
    }

    pub async fn suggestions(&self, query: &str) -> Result<Vec<String>> {
        let res = self.api.post_anonymous("music/get_search_suggestions", json!({ "input": query }), "", false).await?;
        Ok(res.find_all("searchSuggestionRenderer").into_iter().filter_map(|r| r.text("/suggestion")).collect())
    }

    pub async fn album(&self, browse_id: &str) -> Result<CollectionPage> {
        let res = self.browse(browse_id).await?;
        let null = Value::Null;
        let header = res.find("musicResponsiveHeaderRenderer").or_else(|| res.find("musicDetailHeaderRenderer")).unwrap_or(&null);
        let title = header.text("/title").unwrap_or_default();
        let thumbnail = header.get("thumbnail").and_then(J::thumb);
        let artists = parser::artists_from_runs(header.runs("/straplineTextOne"));
        let playlist_id = res
            .find("microformatDataRenderer")
            .and_then(|m| m.s("/urlCanonical"))
            .and_then(|u| u.split_once("list="))
            .map(|(_, l)| l.split('&').next().unwrap_or("").to_string())
            .filter(|l| !l.is_empty())
            .or_else(|| header.find("watchPlaylistEndpoint")?.s("/playlistId").map(Into::into));
        // Album rows carry neither cover nor (often) artist: they're the album's.
        let mut songs = songs_in(res.find("musicShelfRenderer").unwrap_or(&res));
        for s in &mut songs {
            if s.artists.is_empty() {
                s.artists = artists.clone();
            }
            s.album.get_or_insert_with(|| AlbumRef { title: title.clone(), id: Some(browse_id.into()) });
            if s.thumbnail.is_none() {
                s.thumbnail = thumbnail.clone();
            }
        }
        let year = header.text("/subtitle").and_then(|s| s.split(" • ").last().map(String::from)).filter(|y| !y.is_empty());
        let subtitle = [header.text("/straplineTextOne"), year].into_iter().flatten().collect::<Vec<_>>().join(" • ");
        Ok(CollectionPage { id: browse_id.into(), title, subtitle, thumbnail, songs, playlist_id, ..Default::default() })
    }

    /// A playlist with up to `max_pages` pages of songs (100 a page).
    pub async fn playlist(&self, playlist_id: &str, max_pages: usize) -> Result<CollectionPage> {
        let id = bare(playlist_id);
        let res = self.browse(&format!("VL{id}")).await?;
        let null = Value::Null;
        // An editable header means the channel owns the playlist.
        let editable = res.find("musicEditablePlaylistDetailHeaderRenderer");
        let header = editable
            .and_then(|e| e.find("musicResponsiveHeaderRenderer"))
            .or_else(|| res.find("musicResponsiveHeaderRenderer"))
            .or_else(|| res.find("musicDetailHeaderRenderer"))
            .unwrap_or(&null);
        let shelf = res.find("musicPlaylistShelfRenderer").or_else(|| res.find("musicShelfRenderer")).unwrap_or(&null);
        let mut songs = songs_in(shelf);
        let mut set_ids = set_ids_in(shelf);
        let mut token = parser::continuation(shelf).or_else(|| next_token(&res));
        let mut pages = 1;
        while let Some(t) = token.take() {
            if pages >= max_pages {
                break;
            }
            let Ok(more) = self.continue_browse(&t).await else { break };
            let got = songs_in(&more);
            if got.is_empty() {
                break;
            }
            songs.extend(got);
            set_ids.extend(set_ids_in(&more));
            token = next_token(&more);
            pages += 1;
        }
        let songs = unique(songs, |s| s.id.clone());
        let subtitle = [header.text("/straplineTextOne"), header.text("/secondSubtitle").or_else(|| header.text("/subtitle"))]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" • ");
        Ok(CollectionPage {
            id: id.into(),
            title: header.text("/title").unwrap_or_default(),
            subtitle,
            thumbnail: header.get("thumbnail").and_then(J::thumb).or_else(|| songs.first()?.thumbnail.clone()),
            songs,
            playlist_id: Some(id.into()),
            owned: editable.is_some() && self.api.signed_in(),
            set_ids,
        })
    }

    async fn edit_playlist(&self, playlist_id: &str, actions: Vec<Value>) -> Result<()> {
        let res = self.api.post("browse/edit_playlist", json!({ "playlistId": bare(playlist_id), "actions": actions }), "").await?;
        check(&res, "YouTube Music didn't save the change")
    }

    /// Moves an entry of an owned playlist to just before `before`, or to the end.
    pub async fn move_in_playlist(&self, playlist_id: &str, set_id: &str, before: Option<String>) -> Result<()> {
        let mut action = json!({ "action": "ACTION_MOVE_VIDEO_BEFORE", "setVideoId": set_id });
        if let Some(b) = before {
            action["movedSetVideoIdSuccessor"] = json!(b);
        }
        self.edit_playlist(playlist_id, vec![action]).await
    }

    /// Takes songs out of an owned playlist: (song id, entry id) pairs.
    pub async fn remove_from_playlist(&self, playlist_id: &str, entries: Vec<(String, String)>) -> Result<()> {
        let actions = entries
            .into_iter()
            .map(|(v, s)| json!({ "action": "ACTION_REMOVE_VIDEO", "setVideoId": s, "removedVideoId": v }))
            .collect();
        self.edit_playlist(playlist_id, actions).await
    }

    pub async fn add_to_playlist(&self, playlist_id: &str, video_ids: Vec<String>) -> Result<()> {
        let actions = video_ids
            .into_iter()
            .map(|id| json!({ "action": "ACTION_ADD_VIDEO", "addedVideoId": id, "dedupeOption": "DEDUPE_OPTION_SKIP" }))
            .collect();
        self.edit_playlist(playlist_id, actions).await
    }

    /// A new private playlist with the songs already in it.
    pub async fn create_playlist(&self, title: &str, video_ids: Vec<String>) -> Result<String> {
        let mut body = json!({ "title": title, "privacyStatus": "PRIVATE" });
        if !video_ids.is_empty() {
            body["videoIds"] = json!(video_ids);
        }
        let res = self.api.post("playlist/create", body, "").await?;
        res.s("/playlistId").map(Into::into).ok_or_else(|| fail("YouTube Music didn't create it"))
    }

    /// Deletes the channel's own playlist for good; someone else's only leaves the library.
    pub async fn delete_playlist(&self, playlist_id: &str) -> Result<()> {
        let id = bare(playlist_id);
        if self.playlist(id, 1).await?.owned {
            let res = self.api.post("playlist/delete", json!({ "playlistId": id }), "").await?;
            check(&res, "YouTube Music didn't delete it")
        } else {
            self.api.post("like/removelike", json!({ "target": { "playlistId": id } }), "").await?;
            Ok(())
        }
    }

    /// YouTube's "up next" for a song, a playlist or a radio, and where the song's lyrics are.
    pub async fn next(
        &self,
        video_id: Option<&str>,
        playlist_id: Option<&str>,
        params: Option<&str>,
        continuation: Option<&str>,
    ) -> Result<NextResult> {
        let body = |token: Option<&str>| {
            let mut b = json!({ "isAudioOnly": true, "enablePersistentPlaylistPanel": true, "tunerSettingValue": "AUTOMIX_SETTING_NORMAL" });
            match token {
                Some(t) => b["continuation"] = json!(t),
                None => {
                    for (key, value) in [("videoId", video_id), ("playlistId", playlist_id), ("params", params)] {
                        if let Some(v) = value {
                            b[key] = json!(v);
                        }
                    }
                }
            }
            b
        };
        let res = self.api.post("next", body(continuation), "").await?;
        // A single song's page may come without its queue, only a token to load it with.
        let reload = if res.find("playlistPanelRenderer").is_some() || res.find("playlistPanelContinuation").is_some() {
            None
        } else {
            res.find("reloadContinuationData").and_then(|r| r.s("/continuation"))
        };
        let reloaded = match reload {
            Some(t) => self.api.post("next", body(Some(t)), "").await.ok(),
            None => None,
        };
        let panel = reloaded.as_ref().unwrap_or(&res);
        let list = panel.find("playlistPanelRenderer").or_else(|| panel.find("playlistPanelContinuation"));
        let songs = list
            .map(|l| l.arr("/contents"))
            .unwrap_or(&[])
            .iter()
            .filter_map(|item| {
                item.get("playlistPanelVideoRenderer")
                    .or_else(|| item.at("/playlistPanelVideoWrapperRenderer/primaryRenderer/playlistPanelVideoRenderer"))
                    .and_then(parser::panel_video)
            })
            .collect();
        let tab = |prefix: &str| {
            res.find("watchNextTabbedResultsRenderer")
                .map(|t| t.arr("/tabs"))
                .unwrap_or(&[])
                .iter()
                .filter_map(|t| t.s("/tabRenderer/endpoint/browseEndpoint/browseId"))
                .find(|id| id.starts_with(prefix))
                .map(String::from)
        };
        let continuation = panel
            .find("playlistPanelRenderer")
            .and_then(|p| p.get("continuations").and_then(parser::continuation))
            .or_else(|| panel.get("continuationContents").and_then(parser::continuation));
        Ok(NextResult { songs, continuation, lyrics_browse_id: tab("MPLY"), related_id: tab("MPTR") })
    }

    /// Songs like a playlist's (its radio), without the ones already in it.
    pub async fn playlist_suggestions(&self, playlist_id: &str, have: Vec<String>) -> Result<Vec<Song>> {
        let radio = format!("RDAMPL{}", bare(playlist_id));
        let have: HashSet<String> = have.into_iter().collect();
        let songs = self.next(None, Some(&radio), None, None).await?.songs;
        Ok(unique(songs.into_iter().filter(|s| !have.contains(&s.id)).collect(), |s| s.id.clone()))
    }

    pub async fn related(&self, video_id: &str) -> Result<Vec<Shelf>> {
        match self.next(Some(video_id), None, None, None).await?.related_id {
            Some(id) => Ok(parser::shelves(&self.browse(&id).await?)),
            None => Ok(vec![]),
        }
    }

    pub async fn lyrics(&self, browse_id: &str) -> Result<Option<String>> {
        Ok(self.browse(browse_id).await?.find("musicDescriptionShelfRenderer").and_then(|d| d.text("/description")))
    }

    /// Time-synced lines (milliseconds, words) from the Android app's lyrics page.
    pub async fn synced_lyrics(&self, browse_id: &str) -> Result<Vec<(u64, String)>> {
        let res = self.api.android_post("browse", json!({ "browseId": browse_id })).await?;
        Ok(res
            .find("timedLyricsData")
            .and_then(Value::as_array)
            .map(|lines| {
                lines
                    .iter()
                    .filter_map(|l| Some((l.num("/cueRange/startTimeMilliseconds")?, l.s("/lyricLine")?.trim().to_string())))
                    .collect()
            })
            .unwrap_or_default())
    }

    /// (name, email, avatar) of the active channel.
    pub async fn account_info(&self) -> Result<Option<(String, String, String)>> {
        let res = self.api.post("account/account_menu", json!({}), "").await?;
        Ok(res.find("activeAccountHeaderRenderer").map(|h| {
            (
                h.text("/accountName").unwrap_or_else(|| "YouTube Music".into()),
                h.text("/email").or_else(|| h.text("/channelHandle")).unwrap_or_default(),
                h.get("accountPhoto").and_then(J::thumb).unwrap_or_default(),
            )
        }))
    }

    /// Every channel the session can act as.
    pub async fn channels(&self) -> Vec<Channel> {
        let mut out: Vec<Channel> = Vec::new();
        let mut emails = HashSet::new();
        for auth_user in 0..10 {
            let Some(res) = self.api.accounts_list(auth_user).await else { break };
            let email = res.find("googleAccountHeaderRenderer").and_then(|h| h.text("/email"));
            // Past the last account YouTube answers with the first one again.
            if email.as_ref().is_some_and(|e| !emails.insert(e.clone())) {
                break;
            }
            let items = res.find_all("accountItem");
            if items.is_empty() {
                break;
            }
            for item in items {
                let Some(name) = item.text("/accountName") else { continue };
                let page_id = item.find("pageIdToken").and_then(|p| p.s("/pageId"));
                let data_sync_id = item
                    .find("datasyncIdToken")
                    .and_then(|d| d.s("/datasyncIdToken"))
                    .map(String::from)
                    .unwrap_or_else(|| page_id.map_or("||".into(), |p| format!("{p}||brand")));
                out.push(Channel {
                    name,
                    byline: item.text("/channelHandle").or_else(|| item.text("/accountByline")),
                    email: email.clone(),
                    avatar: item.get("accountPhoto").and_then(J::thumb),
                    auth_user,
                    data_sync_id,
                });
            }
        }
        unique(out, |c| format!("{}|{}", c.auth_user, c.data_sync_id))
    }

    /// A library page plus its continuations (they come 25 at a time).
    pub async fn library(&self, browse_id: &str) -> Result<Vec<Item>> {
        let mut out = Vec::new();
        let mut res = self.browse(browse_id).await?;
        for _ in 0..20 {
            out.extend(res.find_all("musicTwoRowItemRenderer").into_iter().filter_map(parser::two_row));
            out.extend(res.find_all("musicResponsiveListItemRenderer").into_iter().filter_map(parser::responsive));
            let Some(token) = parser::continuation(&res) else { break };
            let Ok(more) = self.continue_browse(&token).await else { break };
            res = more;
        }
        Ok(unique(out, |i| i.id.clone()))
    }

    /// The account's YouTube Music history, newest first.
    pub async fn history(&self) -> Result<Vec<Song>> {
        Ok(songs_in(&self.browse("FEmusic_history").await?))
    }

    pub async fn artist(&self, browse_id: &str) -> Result<ArtistPage> {
        let res = self.browse(browse_id).await?;
        let null = Value::Null;
        let header = res
            .find("musicImmersiveHeaderRenderer")
            .or_else(|| res.find("musicVisualHeaderRenderer"))
            .or_else(|| res.find("musicResponsiveHeaderRenderer"))
            .unwrap_or(&null);
        let shelves = parser::shelves(&res);
        let songs = shelves.iter().find(|s| s.rows).map(|s| s.items.iter().filter_map(|i| i.song.clone()).collect()).unwrap_or_default();
        Ok(ArtistPage {
            id: browse_id.into(),
            name: header.text("/title").unwrap_or_default(),
            thumbnail: header.get("thumbnail").and_then(J::thumb),
            songs,
            shelves: shelves.into_iter().filter(|s| !s.rows).collect(),
        })
    }
}
