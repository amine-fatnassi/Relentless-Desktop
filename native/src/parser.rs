//! YouTube Music's renderer objects to app models. Ported from the Android app's Parser.kt (from Prism, GPL-3.0-or-later).
use crate::json::J;
use crate::models::*;
use serde_json::Value;

const ARTIST: &str = "MUSIC_PAGE_TYPE_ARTIST";
const CHANNEL: &str = "MUSIC_PAGE_TYPE_USER_CHANNEL";
const ALBUM: &str = "MUSIC_PAGE_TYPE_ALBUM";
const PLAYLIST: &str = "MUSIC_PAGE_TYPE_PLAYLIST";
const LIBRARY_ARTIST: &str = "MUSIC_PAGE_TYPE_LIBRARY_ARTIST";
const EPISODE: &str = "MUSIC_VIDEO_TYPE_PODCAST_EPISODE";
const TYPE_LABELS: [&str; 10] = ["Song", "Video", "Album", "Single", "EP", "Artist", "Playlist", "Episode", "Podcast", "Profile"];

fn is_duration(t: &str) -> bool {
    let parts: Vec<&str> = t.trim().split(':').collect();
    (2..=3).contains(&parts.len())
        && parts.iter().enumerate().all(|(i, p)| {
            p.bytes().all(|b| b.is_ascii_digit()) && if i == 0 { (1..=2).contains(&p.len()) } else { p.len() == 2 }
        })
}

/// A video unless it's one of YouTube's own songs ("ATV") or the listener's upload.
fn is_video_type(vt: Option<&str>) -> bool {
    matches!(vt, Some(t) if t != "MUSIC_VIDEO_TYPE_ATV" && t != "MUSIC_VIDEO_TYPE_PRIVATELY_OWNED_TRACK")
}

fn page_type(nav: Option<&Value>) -> Option<&str> {
    nav?.s("/browseEndpoint/browseEndpointContextSupportedConfigs/browseEndpointContextMusicConfig/pageType")
}

fn video_type(endpoint: Option<&Value>) -> Option<&str> {
    endpoint?.s("/watchEndpointMusicSupportedConfigs/watchEndpointMusicConfig/musicVideoType")
}

fn joined(runs: &[Value]) -> String {
    runs.iter().filter_map(|r| r.s("/text")).collect()
}

fn browse_ref(run: &Value) -> (String, Option<String>) {
    (run.s("/text").unwrap_or("").into(), run.s("/navigationEndpoint/browseEndpoint/browseId").map(Into::into))
}

pub fn artists_from_runs(runs: &[Value]) -> Vec<ArtistRef> {
    let linked: Vec<ArtistRef> = runs
        .iter()
        .filter(|r| matches!(page_type(r.get("navigationEndpoint")), Some(ARTIST) | Some(CHANNEL)))
        .map(|r| {
            let (name, id) = browse_ref(r);
            ArtistRef { name, id }
        })
        .collect();
    if !linked.is_empty() {
        return linked;
    }
    // Unlinked: "Artist • Album • 3:10" or "Song • Artist • 3:10"
    let all = joined(runs);
    let name = all.split(" • ").map(str::trim).find(|p| {
        !p.is_empty() && !TYPE_LABELS.contains(p) && *p != "Station" && !is_duration(p) && !p.contains(" views") && !p.contains(" plays")
    });
    name.map(|n| n.split(", ").flat_map(|p| p.split(" & ")).map(|p| ArtistRef { name: p.into(), id: None }).collect())
        .unwrap_or_default()
}

fn album_from_runs(runs: &[Value]) -> Option<AlbumRef> {
    runs.iter().find(|r| page_type(r.get("navigationEndpoint")) == Some(ALBUM)).map(|r| {
        let (title, id) = browse_ref(r);
        AlbumRef { title, id }
    })
}

pub fn parse_item(wrapper: &Value) -> Option<Item> {
    if let Some(r) = wrapper.get("musicResponsiveListItemRenderer") {
        return responsive(r);
    }
    if let Some(r) = wrapper.get("musicTwoRowItemRenderer") {
        return two_row(r);
    }
    wrapper.get("playlistPanelVideoRenderer").and_then(panel_video).map(Item::of_song)
}

fn page_item(page: Option<&str>, browse_id: &str, title: &str, subtitle: &str, thumb: Option<String>) -> Option<Item> {
    Some(match page? {
        ALBUM => Item::page("album", browse_id, title, subtitle, thumb),
        ARTIST | CHANNEL => Item::page("artist", browse_id, title, subtitle, thumb),
        LIBRARY_ARTIST => Item::page("artist", browse_id.trim_start_matches("MPLA"), title, subtitle, thumb),
        PLAYLIST => Item::page("playlist", browse_id.strip_prefix("VL").unwrap_or(browse_id), title, subtitle, thumb),
        _ => return None,
    })
}

/// A list row (search results, playlist tracks, Quick picks).
pub fn responsive(r: &Value) -> Option<Item> {
    let cols: Vec<&[Value]> = r
        .get("flexColumns")?
        .as_array()?
        .iter()
        .map(|c| c.runs("/musicResponsiveListItemFlexColumnRenderer/text"))
        .collect();
    let title = joined(cols.first()?);
    if title.trim().is_empty() {
        return None;
    }
    let thumb = r.get("thumbnail").and_then(J::thumb);
    let watch = r
        .at("/overlay/musicItemThumbnailOverlayRenderer/content/musicPlayButtonRenderer/playNavigationEndpoint/watchEndpoint")
        .or_else(|| cols[0].first()?.at("/navigationEndpoint/watchEndpoint"));
    let video_id = r.s("/playlistItemData/videoId").or_else(|| watch?.s("/videoId"));
    let rest: Vec<Value> = cols.iter().skip(1).flat_map(|c| c.iter().cloned()).collect();
    let browse = r.get("navigationEndpoint");
    if let (Some(id), None) = (video_id, page_type(browse)) {
        if video_type(watch) == Some(EPISODE) {
            return None;
        }
        let duration = r
            .text("/fixedColumns/0/musicResponsiveListItemFixedColumnRenderer/text")
            .or_else(|| rest.iter().filter_map(|x| x.s("/text")).filter(|t| is_duration(t)).last().map(Into::into));
        let explicit = r.arr("/badges").iter().any(|b| b.s("/musicInlineBadgeRenderer/icon/iconType") == Some("MUSIC_EXPLICIT_BADGE"));
        return Some(Item::of_song(Song {
            id: id.into(),
            title,
            artists: artists_from_runs(cols.get(1).copied().unwrap_or(&[])),
            album: album_from_runs(&rest),
            duration_sec: parse_duration(duration.as_deref()),
            thumbnail: thumb,
            is_video: is_video_type(video_type(watch)),
            explicit,
        }));
    }
    let browse_id = browse?.s("/browseEndpoint/browseId")?;
    page_item(page_type(browse), browse_id, &title, &joined(&rest), thumb)
}

/// Search's "top result": a song or video to play, or an artist, album or playlist to open.
pub fn card(r: &Value) -> Option<Item> {
    let title_runs = r.runs("/title");
    let title = joined(title_runs);
    if title.trim().is_empty() {
        return None;
    }
    let subtitle_runs = r.runs("/subtitle");
    let subtitle = joined(subtitle_runs);
    let thumb = r.get("thumbnail").and_then(J::thumb);
    let nav = r.get("onTap").or_else(|| title_runs.first()?.get("navigationEndpoint"))?;
    if let Some(w) = nav.get("watchEndpoint") {
        let id = w.s("/videoId")?;
        if video_type(Some(w)) == Some(EPISODE) {
            return None;
        }
        let duration = subtitle_runs.iter().filter_map(|x| x.s("/text")).filter(|t| is_duration(t)).last();
        return Some(Item::of_song(Song {
            id: id.into(),
            title,
            artists: artists_from_runs(subtitle_runs),
            album: album_from_runs(subtitle_runs),
            duration_sec: parse_duration(duration),
            thumbnail: thumb,
            is_video: is_video_type(video_type(Some(w))),
            explicit: false,
        }));
    }
    let browse_id = nav.s("/browseEndpoint/browseId")?;
    page_item(page_type(Some(nav)), browse_id, &title, &subtitle, thumb)
}

/// A card (home shelves, library grids).
pub fn two_row(r: &Value) -> Option<Item> {
    let title = r.text("/title")?;
    let subtitle_runs = r.runs("/subtitle");
    let subtitle = joined(subtitle_runs);
    let thumb = r.get("thumbnailRenderer").and_then(J::thumb);
    let nav = r.get("navigationEndpoint")?;
    let mix = |pid: &str, seed: Option<&str>, params: Option<&str>| Item {
        is_mix: true,
        seed_video_id: seed.map(Into::into),
        params: params.map(Into::into),
        ..Item::page("playlist", pid, &title, &subtitle, thumb.clone())
    };
    if let Some(w) = nav.get("watchEndpoint") {
        let id = w.s("/videoId");
        let pid = w.s("/playlistId");
        let kind = subtitle.split(" • ").next().unwrap_or("").trim().to_lowercase();
        let song_card = id.is_some() && (kind == "song" || kind == "video");
        if let Some(pid) = pid {
            let station = !song_card
                && (id.is_none() || kind == "station" || kind == "mix" || (pid.starts_with("RD") && !pid.starts_with("RDAMVM")));
            if station {
                return Some(mix(pid, id, w.s("/params")));
            }
        }
        let id = id?;
        if video_type(Some(w)) == Some(EPISODE) {
            return None;
        }
        return Some(Item::of_song(Song {
            id: id.into(),
            title: title.clone(),
            artists: artists_from_runs(subtitle_runs),
            album: album_from_runs(subtitle_runs),
            thumbnail: thumb.clone(),
            is_video: is_video_type(video_type(Some(w))),
            ..Song::default()
        }));
    }
    if let Some(w) = nav.get("watchPlaylistEndpoint") {
        return Some(mix(w.s("/playlistId")?, None, w.s("/params")));
    }
    let browse_id = nav.s("/browseEndpoint/browseId")?;
    page_item(page_type(Some(nav)), browse_id, &title, &subtitle, thumb.clone()).or_else(|| {
        ["VL", "PL", "RD"]
            .iter()
            .any(|p| browse_id.starts_with(p))
            .then(|| Item::page("playlist", browse_id.strip_prefix("VL").unwrap_or(browse_id), &title, &subtitle, thumb.clone()))
    })
}

/// A queue row from the "next" endpoint.
pub fn panel_video(r: &Value) -> Option<Song> {
    let byline = r.runs("/longBylineText");
    Some(Song {
        id: r.s("/videoId")?.into(),
        title: r.text("/title")?,
        artists: artists_from_runs(byline),
        album: album_from_runs(byline),
        duration_sec: parse_duration(r.text("/lengthText").as_deref()),
        thumbnail: r.get("thumbnail").and_then(J::thumb),
        is_video: is_video_type(video_type(r.at("/navigationEndpoint/watchEndpoint"))),
        explicit: false,
    })
}

/// Every carousel, list and grid shelf in a browse response.
pub fn shelves(root: &Value) -> Vec<Shelf> {
    let mut sections: Vec<&Value> = root.find_all("sectionListRenderer").iter().flat_map(|s| s.arr("/contents")).collect();
    sections.extend(root.find_all("sectionListContinuation").iter().flat_map(|s| s.arr("/contents")));
    if sections.is_empty() {
        sections.push(root);
    }
    let items = |list: &[Value]| list.iter().filter_map(parse_item).collect::<Vec<_>>();
    let mut out = Vec::new();
    for node in sections {
        if let Some(s) = node.get("musicCarouselShelfRenderer") {
            if let Some(title) = s.text("/header/musicCarouselShelfBasicHeaderRenderer/title") {
                let list = items(s.arr("/contents"));
                if !list.is_empty() {
                    let more = s
                        .s("/header/musicCarouselShelfBasicHeaderRenderer/moreContentButton/buttonRenderer/navigationEndpoint/browseEndpoint/browseId")
                        .map(Into::into);
                    let rows = s.at("/contents/0/musicResponsiveListItemRenderer").is_some();
                    out.push(Shelf { title, items: list, rows, more });
                }
            }
        }
        if let Some(s) = node.get("musicShelfRenderer") {
            let list = items(s.arr("/contents"));
            if !list.is_empty() {
                out.push(Shelf { title: s.text("/title").unwrap_or_default(), items: list, rows: true, more: None });
            }
        }
        if let Some(g) = node.get("gridRenderer") {
            let list = items(g.arr("/items"));
            if !list.is_empty() {
                let title = g.text("/header/gridHeaderRenderer/title").unwrap_or_default();
                out.push(Shelf { title, items: list, rows: false, more: None });
            }
        }
    }
    out
}

pub fn continuation(root: &Value) -> Option<String> {
    root.find("nextContinuationData")
        .and_then(|v| v.s("/continuation"))
        .or_else(|| root.find("nextRadioContinuationData")?.s("/continuation"))
        .or_else(|| root.find("continuationCommand")?.s("/token"))
        .map(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert!(is_duration("3:45") && is_duration("1:02:03"));
        assert!(!is_duration("2024") && !is_duration("3:5"));
        assert_eq!(parse_duration(Some("1:02:03")), 3723);
    }

    #[test]
    fn song_row() {
        let r = serde_json::json!({
            "flexColumns": [
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Title"}]}}},
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Song • A & B • 3:10"}]}}}
            ],
            "playlistItemData": {"videoId": "abc"}
        });
        let item = responsive(&r).unwrap();
        assert_eq!(item.kind, "song");
        assert_eq!(item.subtitle, "A, B");
    }
}
