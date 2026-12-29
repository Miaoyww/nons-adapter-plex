use crate::client::{records, valid_id, Client, Credentials};
use crate::{Error, Host, Result, SOURCE};
use serde_json::{json, Value};

const MAX_LOCAL_RESULTS: usize = 10_000;
const PAGE_SIZE: usize = 100;

pub fn read_track(host: &impl Host, request: &Value) -> Result<Value> {
    let id = reference_id(&request["reference"], "track", "track.reference")?;
    let credentials = Credentials::load(host)?;
    let container = Client::new(host, &credentials).metadata(&id)?;
    let item = metadata_for_id(&container, &id)?;
    let track = track_from_item(&item)?;
    if track["reference"]["id"] != id {
        return Err(Error::new("invalidData", "track.identity"));
    }
    Ok(track)
}

pub fn resolve_cover(host: &impl Host, request: &Value) -> Result<Value> {
    let reference = request["reference"]
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty() && value.len() <= 2048)
        .ok_or_else(|| Error::new("invalidData", "cover.reference"))?;
    let size = match request["size"].as_str().unwrap_or("normal") {
        "small" => Some(160),
        "normal" => Some(320),
        "large" => Some(600),
        "exlarge" => Some(1000),
        "original" => None,
        _ => return Err(Error::new("invalidData", "cover.size")),
    };
    let credentials = Credentials::load(host)?;
    let client = Client::new(host, &credentials);
    Ok(json!({
        "url":client.cover_url(reference, size)?,
        "headers":client.image_headers()
    }))
}

pub fn resolve_playback(host: &impl Host, request: &Value) -> Result<Value> {
    let id = reference_id(&request["track"], "track", "playback.reference")?;
    let credentials = Credentials::load(host)?;
    let client = Client::new(host, &credentials);
    let container = client.metadata(&id)?;
    let item = metadata_for_id(&container, &id)
        .map_err(|_| Error::new("notFound", "playback.metadata"))?;
    let media = records(&item, "Media")
        .into_iter()
        .next()
        .ok_or_else(|| Error::new("notFound", "playback.media"))?;
    let part = records(media, "Part")
        .into_iter()
        .next()
        .ok_or_else(|| Error::new("notFound", "playback.part"))?;
    let part_key = part["key"]
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::new("invalidData", "playback.part-key"))?;
    let url = client.stream_url(part_key)?;
    Ok(json!({
        "metadata":{
            "actualQuality":"原始文件",
            "extent":{"kind":"full"},
            "expiresAtMs":null
        },
        "url":url,
        "headers":client.playback_headers()
    }))
}

pub fn report_playback(host: &impl Host, request: &Value) -> Result<Value> {
    if request["event"].as_str() != Some("ended")
        || request["endReason"].as_str() != Some("natural")
        || request["isPreview"] == true
        || request["playedMs"].as_u64().unwrap_or(0) == 0
    {
        return Ok(Value::Null);
    }
    let id = reference_id(&request["track"], "track", "report.track")?;
    let credentials = Credentials::load(host)?;
    Client::new(host, &credentials).scrobble(&id)?;
    Ok(Value::Null)
}

pub fn business(host: &impl Host, request: &Value) -> Result<Value> {
    let operation = request["operation"]
        .as_str()
        .ok_or_else(|| Error::new("invalidData", "business.operation"))?;
    match operation {
        "search" => search(host, request),
        "suggestions" => suggestions(host, request),
        "detail" => detail(host, request),
        "tracks" => entity_tracks(host, request, &request["entity"]),
        "artistAlbums" => artist_albums(host, request),
        "artistTracks" => artist_tracks(host, request),
        "trackInformation" => track_information(host, request),
        "librarySummary" => library_summary(host),
        "libraryCollections" => library_collections(host, request),
        "libraryTracks" => library_tracks(host, request),
        "history" => Ok(tracks_page(Vec::new(), None, Some(0))),
        "favorites" => Ok(json!({
            "type":"favorites",
            "data":favorite_tracks_all(host)?.iter().filter_map(|track| {
                track.get("reference").cloned()
            }).collect::<Vec<_>>()
        })),
        "favoritesPage" => favorites_page(host, request),
        "favoritesTracks" => favorites_tracks(host, request),
        "setFavorite" => set_favorite(host, request),
        "createPlaylist" => create_playlist(host, request),
        "updatePlaylist" => update_playlist(host, request),
        "deletePlaylist" => delete_playlist(host, request),
        "playlistTrack" => playlist_track(host, request),
        _ => Err(Error::new("unsupported", "business.operation")),
    }
}

fn search(host: &impl Host, request: &Value) -> Result<Value> {
    let keyword = request["keyword"]
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty() && value.len() <= 256)
        .ok_or_else(|| Error::new("invalidData", "search.keyword"))?;
    let kind = request["kind"]
        .as_str()
        .ok_or_else(|| Error::new("invalidData", "search.kind"))?;
    let (offset, limit) = page_request(&request["page"])?;
    let credentials = Credentials::load(host)?;
    let client = Client::new(host, &credentials);
    if kind == "playlist" {
        let needle = keyword.to_lowercase();
        let matches = all_playlists(&client)?
            .into_iter()
            .filter(|playlist| string(playlist, "title").to_lowercase().contains(&needle))
            .collect::<Vec<_>>();
        let slice = local_slice(&matches, offset, limit);
        return Ok(entities_page(
            slice.iter().map(playlist_entity).collect(),
            next_cursor(offset, limit, slice.len(), Some(matches.len() as u64)),
        ));
    }
    let item_type = match kind {
        "track" => "10",
        "album" => "9",
        "artist" => "8",
        _ => return Err(Error::new("invalidData", "search.kind")),
    };
    let container = client.library_items(
        &credentials.library_id,
        item_type,
        &[
            ("title", keyword.to_owned()),
            ("X-Plex-Container-Start", offset.to_string()),
            ("X-Plex-Container-Size", limit.to_string()),
        ],
    )?;
    let items = metadata_items(&container)
        .into_iter()
        .take(limit)
        .collect::<Vec<_>>();
    let cursor = next_cursor(offset, limit, items.len(), total_of(&container));
    match kind {
        "track" => Ok(tracks_page(
            parse_tracks(&items)?,
            cursor,
            total_of(&container),
        )),
        "album" => Ok(entities_page(
            items.iter().map(album_entity).collect(),
            cursor,
        )),
        "artist" => Ok(entities_page(
            items.iter().map(artist_entity).collect(),
            cursor,
        )),
        _ => unreachable!(),
    }
}

fn suggestions(host: &impl Host, request: &Value) -> Result<Value> {
    let keyword = request["keyword"]
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty() && value.len() <= 256)
        .ok_or_else(|| Error::new("invalidData", "suggestions.keyword"))?;
    let credentials = Credentials::load(host)?;
    let client = Client::new(host, &credentials);
    let mut values = Vec::new();
    for item_type in ["10", "9", "8"] {
        let container = client.library_items(
            &credentials.library_id,
            item_type,
            &[
                ("title", keyword.to_owned()),
                ("X-Plex-Container-Start", "0".into()),
                ("X-Plex-Container-Size", "5".into()),
            ],
        )?;
        for item in metadata_items(&container) {
            let name = string(&item, "title");
            if !name.is_empty() && !values.iter().any(|value| value == name) {
                values.push(name.to_owned());
                if values.len() == 5 {
                    break;
                }
            }
        }
        if values.len() == 5 {
            break;
        }
    }
    Ok(json!({"type":"suggestions","data":values}))
}

fn detail(host: &impl Host, request: &Value) -> Result<Value> {
    let entity = &request["entity"];
    let kind = entity["kind"]
        .as_str()
        .ok_or_else(|| Error::new("invalidData", "detail.kind"))?;
    if entity["source"] != SOURCE || !matches!(kind, "album" | "artist" | "playlist") {
        return Err(Error::new("invalidData", "detail.entity"));
    }
    let id = id_value(&entity["id"]).ok_or_else(|| Error::new("invalidData", "detail.id"))?;
    let credentials = Credentials::load(host)?;
    let container = Client::new(host, &credentials).metadata(&id)?;
    let item = metadata_for_id(&container, &id)?;
    let description = nonempty(string(&item, "summary")).map(str::to_owned);
    let album_count = if kind == "artist" {
        item.get("albumCount").and_then(Value::as_u64)
    } else {
        None
    };
    let item = match kind {
        "album" => album_entity(&item),
        "artist" => artist_entity(&item),
        "playlist" => playlist_entity(&item),
        _ => unreachable!(),
    };
    Ok(json!({
        "type":"detail",
        "data":{
            "item":item,
            "description":description,
            "albumCount":album_count
        }
    }))
}

fn entity_tracks(host: &impl Host, request: &Value, entity: &Value) -> Result<Value> {
    let kind = entity["kind"]
        .as_str()
        .ok_or_else(|| Error::new("invalidData", "tracks.kind"))?;
    let id = reference_id(entity, kind, "tracks.entity")?;
    let (offset, limit) = page_request(&request["page"])?;
    let credentials = Credentials::load(host)?;
    let client = Client::new(host, &credentials);
    let container = match kind {
        "album" => client.children(&id, offset, limit)?,
        "playlist" => client.playlist_items(&id, offset, limit)?,
        "artist" => {
            return artist_tracks_page(&client, &credentials, &id, offset, limit);
        }
        _ => return Err(Error::new("invalidData", "tracks.kind")),
    };
    let items = metadata_items(&container)
        .into_iter()
        .take(limit)
        .collect::<Vec<_>>();
    let tracks = parse_tracks(&items)?;
    let total = total_of(&container);
    Ok(tracks_page(
        tracks,
        next_cursor(offset, limit, items.len(), total),
        total,
    ))
}

fn artist_tracks_page(
    client: &Client<'_, impl Host>,
    credentials: &Credentials,
    id: &str,
    offset: usize,
    limit: usize,
) -> Result<Value> {
    let container = client.library_items(
        &credentials.library_id,
        "10",
        &[
            ("artist.id", id.to_owned()),
            ("sort", "titleSort:asc".into()),
            ("X-Plex-Container-Start", offset.to_string()),
            ("X-Plex-Container-Size", limit.to_string()),
        ],
    )?;
    let items = metadata_items(&container)
        .into_iter()
        .take(limit)
        .collect::<Vec<_>>();
    let total = total_of(&container);
    Ok(tracks_page(
        parse_tracks(&items)?,
        next_cursor(offset, limit, items.len(), total),
        total,
    ))
}

fn artist_albums(host: &impl Host, request: &Value) -> Result<Value> {
    let id = reference_id(&request["artist"], "artist", "artist.id")?;
    let (offset, limit) = page_request(&request["page"])?;
    let credentials = Credentials::load(host)?;
    let container = Client::new(host, &credentials).children(&id, offset, limit)?;
    let items = metadata_items(&container)
        .into_iter()
        .take(limit)
        .collect::<Vec<_>>();
    let cursor = next_cursor(offset, limit, items.len(), total_of(&container));
    Ok(entities_page(
        items.iter().map(album_entity).collect(),
        cursor,
    ))
}

fn artist_tracks(host: &impl Host, request: &Value) -> Result<Value> {
    let id = reference_id(&request["artist"], "artist", "artist.id")?;
    let (offset, limit) = page_request(&request["page"])?;
    let credentials = Credentials::load(host)?;
    artist_tracks_page(
        &Client::new(host, &credentials),
        &credentials,
        &id,
        offset,
        limit,
    )
}

fn track_information(host: &impl Host, request: &Value) -> Result<Value> {
    let id = reference_id(&request["track"], "track", "track.id")?;
    let credentials = Credentials::load(host)?;
    let client = Client::new(host, &credentials);
    let container = client.metadata(&id)?;
    let item = metadata_for_id(&container, &id)?;
    let album_reference = album_reference(&item);
    let mut published = published_at(&item);
    if published.is_none() {
        if let Some(album_id) = id_value(&item["parentRatingKey"]) {
            if let Ok(album_container) = client.metadata(&album_id) {
                if let Ok(album) = metadata_for_id(&album_container, &album_id) {
                    published = published_at(&album);
                }
            }
        }
    }
    Ok(json!({
        "type":"information",
        "data":{
            "artists":track_artists(&item),
            "albumReference":album_reference,
            "publishedAt":published
        }
    }))
}

fn library_summary(host: &impl Host) -> Result<Value> {
    let credentials = Credentials::load(host)?;
    let client = Client::new(host, &credentials);
    let (liked, _, _) = favorite_tracks_page(&client, &credentials, 0, 100)?;
    Ok(json!({
        "type":"summary",
        "data":{
            "account":crate::connection::account_record(&credentials),
            "likedPlaylist":null,
            "likedTracks":liked,
            "likedError":null
        }
    }))
}

fn library_tracks(host: &impl Host, request: &Value) -> Result<Value> {
    let (offset, limit) = page_request(&request["page"])?;
    let credentials = Credentials::load(host)?;
    let container = Client::new(host, &credentials).library_items(
        &credentials.library_id,
        "10",
        &[
            ("sort", "titleSort:asc".into()),
            ("X-Plex-Container-Start", offset.to_string()),
            ("X-Plex-Container-Size", limit.to_string()),
        ],
    )?;
    let items = metadata_items(&container)
        .into_iter()
        .take(limit)
        .collect::<Vec<_>>();
    let total = total_of(&container);
    Ok(tracks_page(
        parse_tracks(&items)?,
        next_cursor(offset, limit, items.len(), total),
        total,
    ))
}

fn library_collections(host: &impl Host, request: &Value) -> Result<Value> {
    let kind = request["kind"]
        .as_str()
        .ok_or_else(|| Error::new("invalidData", "collections.kind"))?;
    let filter = request["filter"].as_str().unwrap_or("all");
    let (offset, limit) = page_request(&request["page"])?;
    let credentials = Credentials::load(host)?;
    let client = Client::new(host, &credentials);
    match kind {
        "album" | "artist" => {
            let item_type = if kind == "album" { "9" } else { "8" };
            let container = client.library_items(
                &credentials.library_id,
                item_type,
                &[
                    ("sort", "titleSort:asc".into()),
                    ("X-Plex-Container-Start", offset.to_string()),
                    ("X-Plex-Container-Size", limit.to_string()),
                ],
            )?;
            let items = metadata_items(&container)
                .into_iter()
                .take(limit)
                .collect::<Vec<_>>();
            let entities = if kind == "album" {
                items.iter().map(album_entity).collect()
            } else {
                items.iter().map(artist_entity).collect()
            };
            Ok(entities_page(
                entities,
                next_cursor(offset, limit, items.len(), total_of(&container)),
            ))
        }
        "playlist" => {
            if matches!(filter, "liked" | "collected") {
                return Ok(entities_page(Vec::new(), None));
            }
            let playlists = all_playlists(&client)?;
            let filtered = if matches!(filter, "mine" | "created") {
                playlists
                    .into_iter()
                    .filter(|playlist| !is_smart(playlist))
                    .collect::<Vec<_>>()
            } else {
                playlists
            };
            let page = local_slice(&filtered, offset, limit);
            Ok(entities_page(
                page.iter().map(playlist_entity).collect(),
                next_cursor(offset, limit, page.len(), Some(filtered.len() as u64)),
            ))
        }
        _ => Err(Error::new("invalidData", "collections.kind")),
    }
}

fn favorites_page(host: &impl Host, request: &Value) -> Result<Value> {
    let (offset, limit) = page_request(&request["page"])?;
    let credentials = Credentials::load(host)?;
    let client = Client::new(host, &credentials);
    let (tracks, cursor, _) = favorite_tracks_page(&client, &credentials, offset, limit)?;
    let items = tracks
        .iter()
        .filter_map(|track| track.get("reference").cloned())
        .collect::<Vec<_>>();
    Ok(json!({
        "type":"favoritesPage",
        "data":{"items":items,"nextCursor":cursor}
    }))
}

fn favorites_tracks(host: &impl Host, request: &Value) -> Result<Value> {
    let (offset, limit) = page_request(&request["page"])?;
    let credentials = Credentials::load(host)?;
    let client = Client::new(host, &credentials);
    let (tracks, cursor, total) = favorite_tracks_page(&client, &credentials, offset, limit)?;
    Ok(tracks_page(tracks, cursor, total))
}

fn favorite_tracks_page(
    client: &Client<'_, impl Host>,
    credentials: &Credentials,
    offset: usize,
    limit: usize,
) -> Result<(Vec<Value>, Option<String>, Option<u64>)> {
    let container = client.library_items(
        &credentials.library_id,
        "10",
        &[
            ("userRating>", "8".into()),
            ("sort", "titleSort:asc".into()),
            ("X-Plex-Container-Start", offset.to_string()),
            ("X-Plex-Container-Size", limit.to_string()),
        ],
    )?;
    let items = metadata_items(&container)
        .into_iter()
        .take(limit)
        .collect::<Vec<_>>();
    let total = total_of(&container);
    let tracks = parse_tracks(&items)?;
    let cursor = next_cursor(offset, limit, tracks.len(), total);
    Ok((tracks, cursor, total))
}

fn favorite_tracks_all(host: &impl Host) -> Result<Vec<Value>> {
    let credentials = Credentials::load(host)?;
    let client = Client::new(host, &credentials);
    let mut tracks = Vec::new();
    let mut offset = 0;
    loop {
        let (mut batch, cursor, _) =
            favorite_tracks_page(&client, &credentials, offset, PAGE_SIZE)?;
        let count = batch.len();
        tracks.append(&mut batch);
        if count == 0 || cursor.is_none() || tracks.len() >= MAX_LOCAL_RESULTS {
            break;
        }
        offset = tracks.len();
    }
    tracks.truncate(MAX_LOCAL_RESULTS);
    Ok(tracks)
}

fn set_favorite(host: &impl Host, request: &Value) -> Result<Value> {
    let track = &request["track"];
    let id = reference_id(track, "track", "favorite.track")?;
    let liked = request["liked"]
        .as_bool()
        .ok_or_else(|| Error::new("invalidData", "favorite.liked"))?;
    let credentials = Credentials::load(host)?;
    Client::new(host, &credentials).rate(&id, liked)?;
    Ok(write_impact(
        &[
            "setFavorite",
            "favorites",
            "favoritesPage",
            "favoritesTracks",
            "librarySummary",
            "tracks",
        ],
        vec![track.clone()],
    ))
}

fn create_playlist(host: &impl Host, request: &Value) -> Result<Value> {
    let name = playlist_name(request["name"].as_str().unwrap_or_default())?;
    let credentials = Credentials::load(host)?;
    let client = Client::new(host, &credentials);
    let container = client.create_playlist(name)?;
    let entities = metadata_items(&container)
        .into_iter()
        .filter_map(|item| id_value(&item["ratingKey"]).map(|id| playlist_ref(&id)))
        .collect();
    Ok(write_impact(
        &["createPlaylist", "libraryCollections"],
        entities,
    ))
}

fn update_playlist(host: &impl Host, request: &Value) -> Result<Value> {
    let playlist = &request["playlist"];
    let id = reference_id(playlist, "playlist", "playlist.id")?;
    let name = playlist_name(request["name"].as_str().unwrap_or_default())?;
    let description = request["description"].as_str().unwrap_or_default();
    if description.chars().count() > 4000
        || description
            .chars()
            .any(|character| character.is_control() && character != '\n')
    {
        return Err(Error::new("invalidData", "playlist.description"));
    }
    let credentials = Credentials::load(host)?;
    Client::new(host, &credentials).update_playlist(&id, name, description)?;
    Ok(write_impact(
        &["updatePlaylist", "libraryCollections", "detail", "tracks"],
        vec![playlist.clone()],
    ))
}

fn delete_playlist(host: &impl Host, request: &Value) -> Result<Value> {
    let playlist = &request["playlist"];
    let id = reference_id(playlist, "playlist", "playlist.id")?;
    let credentials = Credentials::load(host)?;
    Client::new(host, &credentials).delete_playlist(&id)?;
    Ok(write_impact(
        &[
            "deletePlaylist",
            "libraryCollections",
            "detail",
            "tracks",
            "favorites",
        ],
        vec![playlist.clone()],
    ))
}

fn playlist_track(host: &impl Host, request: &Value) -> Result<Value> {
    let playlist = &request["playlist"];
    let playlist_id = reference_id(playlist, "playlist", "playlist.id")?;
    let track = &request["track"];
    let track_id = reference_id(track, "track", "playlist.track")?;
    let add = request["add"]
        .as_bool()
        .ok_or_else(|| Error::new("invalidData", "playlist.add"))?;
    let credentials = Credentials::load(host)?;
    let client = Client::new(host, &credentials);
    if add {
        client.add_playlist_item(&playlist_id, &track_id)?;
    } else {
        let items = all_playlist_items(&client, &playlist_id)?;
        for item in items {
            if item["ratingKey"].as_str().map(str::trim) == Some(track_id.as_str()) {
                if let Some(item_id) = id_value(&item["playlistItemID"]) {
                    client.delete_playlist_item(&playlist_id, &item_id)?;
                }
            }
        }
    }
    Ok(write_impact(
        &["playlistTrack", "libraryCollections", "detail", "tracks"],
        vec![playlist.clone(), track.clone()],
    ))
}

fn playlist_name(value: &str) -> Result<&str> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > 255 || value.chars().any(char::is_control) {
        return Err(Error::new("invalidData", "playlist.name"));
    }
    Ok(value)
}

fn all_playlists(client: &Client<'_, impl Host>) -> Result<Vec<Value>> {
    let mut items = Vec::new();
    let mut offset = 0;
    loop {
        let container = client.playlists(offset, PAGE_SIZE)?;
        let mut batch = metadata_items(&container)
            .into_iter()
            .take(PAGE_SIZE)
            .collect::<Vec<_>>();
        let total = total_of(&container);
        let count = batch.len();
        items.append(&mut batch);
        if count == 0
            || next_cursor(offset, PAGE_SIZE, count, total).is_none()
            || items.len() >= MAX_LOCAL_RESULTS
        {
            break;
        }
        offset += count;
    }
    items.truncate(MAX_LOCAL_RESULTS);
    Ok(items)
}

fn all_playlist_items(client: &Client<'_, impl Host>, id: &str) -> Result<Vec<Value>> {
    let mut items = Vec::new();
    let mut offset = 0;
    loop {
        let container = client.playlist_items(id, offset, PAGE_SIZE)?;
        let mut batch = metadata_items(&container)
            .into_iter()
            .take(PAGE_SIZE)
            .collect::<Vec<_>>();
        let total = total_of(&container);
        let count = batch.len();
        items.append(&mut batch);
        if count == 0
            || next_cursor(offset, PAGE_SIZE, count, total).is_none()
            || items.len() >= MAX_LOCAL_RESULTS
        {
            break;
        }
        offset += count;
    }
    items.truncate(MAX_LOCAL_RESULTS);
    Ok(items)
}

fn parse_tracks(items: &[Value]) -> Result<Vec<Value>> {
    items.iter().map(track_from_item).collect()
}

fn track_from_item(item: &Value) -> Result<Value> {
    let id = item_id(item).ok_or_else(|| Error::new("invalidData", "track.id"))?;
    let title = nonempty(string(item, "title")).unwrap_or("未命名歌曲");
    let artists = track_artists(item);
    let artist = artists
        .iter()
        .filter_map(|credit| credit.get("name").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join(" / ");
    let album = string(item, "parentTitle").to_owned();
    let album_reference = id_value(&item["parentRatingKey"])
        .map(|album_id| album_ref(&album_id))
        .unwrap_or(Value::Null);
    let duration_ms = item["duration"].as_u64().unwrap_or(0);
    Ok(json!({
        "reference":track_ref(&id),
        "title":title,
        "aliases":[],
        "artist":artist,
        "artists":artists,
        "album":album,
        "albumReference":album_reference,
        "durationMs":duration_ms,
        "cover":cover_from(item, &["parentThumb", "thumb", "grandparentThumb"]),
        "associations":[],
        "lyricIdentifiers":[]
    }))
}

fn track_artists(item: &Value) -> Vec<Value> {
    let name = nonempty(string(item, "originalTitle"))
        .or_else(|| nonempty(string(item, "grandparentTitle")));
    let Some(name) = name else {
        return Vec::new();
    };
    vec![json!({
        "name":name,
        "reference":id_value(&item["grandparentRatingKey"]).map(|id| artist_ref(&id))
    })]
}

fn album_reference(item: &Value) -> Value {
    id_value(&item["parentRatingKey"])
        .map(|id| album_ref(&id))
        .unwrap_or(Value::Null)
}

fn album_entity(item: &Value) -> Value {
    let id = item_id(item).unwrap_or_default();
    let name = nonempty(string(item, "title")).unwrap_or("未命名专辑");
    let artists = album_artists(item);
    let subtitle = artists
        .iter()
        .filter_map(|credit| credit.get("name").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join(" / ");
    json!({
        "reference":album_ref(&id),
        "name":name,
        "cover":cover_from(item, &["thumb", "parentThumb"]),
        "subtitle":subtitle,
        "trackCount":item.get("leafCount").and_then(Value::as_u64).unwrap_or(0),
        "creator":null,
        "liked":is_favorite(item),
        "playCount":item.get("viewCount").and_then(Value::as_u64),
        "publishedAt":published_at(item),
        "artists":artists
    })
}

fn album_artists(item: &Value) -> Vec<Value> {
    let Some(name) =
        nonempty(string(item, "parentTitle")).or_else(|| nonempty(string(item, "originalTitle")))
    else {
        return Vec::new();
    };
    vec![json!({
        "name":name,
        "reference":id_value(&item["parentRatingKey"]).map(|id| artist_ref(&id))
    })]
}

fn artist_entity(item: &Value) -> Value {
    let id = item_id(item).unwrap_or_default();
    let name = nonempty(string(item, "title")).unwrap_or("未知歌手");
    let subtitle = item
        .get("albumCount")
        .and_then(Value::as_u64)
        .filter(|count| *count > 0)
        .map(|count| format!("{count} 张专辑"))
        .unwrap_or_default();
    json!({
        "reference":artist_ref(&id),
        "name":name,
        "cover":cover_from(item, &["thumb"]),
        "subtitle":subtitle,
        "trackCount":0,
        "creator":null,
        "liked":is_favorite(item),
        "playCount":null,
        "publishedAt":null,
        "artists":[]
    })
}

fn playlist_entity(item: &Value) -> Value {
    let id = item_id(item).unwrap_or_default();
    let name = nonempty(string(item, "title")).unwrap_or("未命名歌单");
    json!({
        "reference":playlist_ref(&id),
        "name":name,
        "cover":cover_from(item, &["composite", "thumb"]),
        "subtitle":string(item, "summary"),
        "trackCount":item.get("leafCount").and_then(Value::as_u64).unwrap_or(0),
        "creator":null,
        "liked":false,
        "playCount":null,
        "publishedAt":item.get("addedAt").and_then(Value::as_u64)
            .filter(|seconds| *seconds > 0)
            .map(|seconds| seconds.saturating_mul(1000)),
        "artists":[]
    })
}

fn cover_from(item: &Value, keys: &[&str]) -> Value {
    for key in keys {
        if let Some(reference) = nonempty(string(item, key)) {
            if reference.len() <= 2048 {
                return json!({"reference":reference});
            }
        }
    }
    json!({"original":"","small":"","normal":"","large":"","exlarge":""})
}

fn is_favorite(item: &Value) -> bool {
    item.get("userRating")
        .and_then(Value::as_f64)
        .is_some_and(|rating| rating >= 8.0)
}

fn is_smart(item: &Value) -> bool {
    item["smart"]
        .as_bool()
        .unwrap_or_else(|| item["smart"].as_u64().unwrap_or(0) != 0)
}

fn published_at(item: &Value) -> Option<u64> {
    if let Some(value) = item
        .get("originallyAvailableAt")
        .and_then(Value::as_str)
        .and_then(parse_iso_date_ms)
    {
        return Some(value);
    }
    item.get("year")
        .and_then(Value::as_u64)
        .filter(|year| (1..=9999).contains(year))
        .map(|year| days_from_civil(year as i64, 1, 1))
        .filter(|days| *days >= 0)
        .map(|days| (days as u64).saturating_mul(86_400_000))
}

fn parse_iso_date_ms(input: &str) -> Option<u64> {
    let date = input.get(0..10)?;
    let mut parts = date.split('-');
    let year: i64 = parts.next()?.parse().ok()?;
    let month: i64 = parts.next()?.parse().ok()?;
    let day: i64 = parts.next()?.parse().ok()?;
    if year < 1 || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let days = days_from_civil(year, month, day);
    (days >= 0).then(|| (days as u64).saturating_mul(86_400_000))
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_prime = (month + 9) % 12;
    let day_of_year = (153 * month_prime + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn string<'a>(item: &'a Value, key: &str) -> &'a str {
    item.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
}

fn nonempty(value: &str) -> Option<&str> {
    (!value.is_empty()).then_some(value)
}

fn id_value(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|value| valid_id(value))
        .map(str::to_owned)
}

fn item_id(item: &Value) -> Option<String> {
    id_value(&item["ratingKey"])
}

fn reference_id(value: &Value, kind: &str, stage: &str) -> Result<String> {
    if value["source"] != SOURCE || value["kind"] != kind {
        return Err(Error::new("invalidData", stage));
    }
    id_value(&value["id"]).ok_or_else(|| Error::new("invalidData", stage))
}

fn metadata_items(container: &Value) -> Vec<Value> {
    records(container, "Metadata")
        .into_iter()
        .map(|item| merge_hoisted(container, item))
        .collect()
}

fn merge_hoisted(container: &Value, item: &Value) -> Value {
    let mut merged = container.as_object().cloned().unwrap_or_default();
    for key in [
        "Metadata",
        "Directory",
        "Hub",
        "size",
        "totalSize",
        "offset",
        "identifier",
    ] {
        merged.remove(key);
    }
    if let Some(item) = item.as_object() {
        for (key, value) in item {
            merged.insert(key.clone(), value.clone());
        }
    }
    Value::Object(merged)
}

fn metadata_for_id(container: &Value, id: &str) -> Result<Value> {
    metadata_items(container)
        .into_iter()
        .find(|item| item_id(item).as_deref() == Some(id))
        .ok_or_else(|| Error::new("invalidData", "metadata.identity"))
}

fn total_of(container: &Value) -> Option<u64> {
    container.get("totalSize").and_then(Value::as_u64)
}

fn page_request(page: &Value) -> Result<(usize, usize)> {
    let limit = page["limit"]
        .as_u64()
        .filter(|limit| (1..=100).contains(limit))
        .ok_or_else(|| Error::new("invalidData", "page.limit"))? as usize;
    let offset = match page.get("cursor") {
        None | Some(Value::Null) => 0,
        Some(Value::String(cursor)) => cursor
            .strip_prefix("o:")
            .and_then(|value| value.parse::<usize>().ok())
            .filter(|offset| *offset <= MAX_LOCAL_RESULTS)
            .ok_or_else(|| Error::new("invalidData", "page.cursor"))?,
        _ => return Err(Error::new("invalidData", "page.cursor")),
    };
    Ok((offset, limit))
}

fn next_cursor(offset: usize, limit: usize, returned: usize, total: Option<u64>) -> Option<String> {
    if returned == 0 {
        return None;
    }
    let next = offset.saturating_add(returned);
    if next > MAX_LOCAL_RESULTS {
        return None;
    }
    let more = match total {
        Some(total) => (next as u64) < total,
        None => returned == limit,
    };
    more.then(|| format!("o:{next}"))
}

fn local_slice<T>(items: &[T], offset: usize, limit: usize) -> &[T] {
    let start = offset.min(items.len());
    let end = start.saturating_add(limit).min(items.len());
    &items[start..end]
}

fn track_ref(id: &str) -> Value {
    json!({"source":SOURCE,"kind":"track","id":id})
}

fn album_ref(id: &str) -> Value {
    json!({"source":SOURCE,"kind":"album","id":id})
}

fn artist_ref(id: &str) -> Value {
    json!({"source":SOURCE,"kind":"artist","id":id})
}

fn playlist_ref(id: &str) -> Value {
    json!({"source":SOURCE,"kind":"playlist","id":id})
}

fn tracks_page(items: Vec<Value>, next_cursor: Option<String>, total: Option<u64>) -> Value {
    json!({
        "type":"tracks",
        "data":{"items":items,"nextCursor":next_cursor,"total":total,"description":null}
    })
}

fn entities_page(items: Vec<Value>, next_cursor: Option<String>) -> Value {
    json!({"type":"entities","data":{"items":items,"nextCursor":next_cursor}})
}

fn write_impact(operations: &[&str], entities: Vec<Value>) -> Value {
    json!({
        "type":"write",
        "data":{
            "operations":operations,
            "entities":entities
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::MockHost;
    use nons_music_adapter_sdk::business::BusinessResponse;
    use nons_music_adapter_sdk::identity::{MusicTrack, SourceId};
    use std::collections::HashMap;

    fn credentials() -> Credentials {
        Credentials::new("http://nas.local:32400", "token-1")
            .unwrap()
            .with_server("machine-1", "listener", "Living Room", "2", "Music")
            .unwrap()
    }

    fn authenticated(host: MockHost) -> MockHost {
        *host.credential.borrow_mut() = credentials().encode().unwrap();
        host
    }

    fn source() -> SourceId {
        SourceId::try_from(SOURCE.to_owned()).unwrap()
    }

    fn track_metadata() -> Value {
        json!({
            "ratingKey":"101",
            "type":"track",
            "title":"夜航",
            "originalTitle":"示例歌手",
            "grandparentTitle":"示例歌手",
            "grandparentRatingKey":"11",
            "parentTitle":"示例专辑",
            "parentRatingKey":"21",
            "parentThumb":"/library/metadata/21/thumb/100",
            "duration":245000,
            "userRating":10,
            "Media":[{"container":"flac","Part":[{"key":"/library/parts/9/file.flac","size":123}]}]
        })
    }

    fn metadata_response(items: Vec<Value>, total: Option<u64>) -> Value {
        let mut container = json!({"size":items.len(),"Metadata":items});
        if let Some(total) = total {
            container["totalSize"] = json!(total);
        }
        json!({"MediaContainer":container})
    }

    fn assert_business(result: &Value, request: Value) {
        let typed: BusinessResponse = serde_json::from_value(result.clone()).unwrap();
        typed
            .validate(&serde_json::from_value(request).unwrap(), &source())
            .unwrap();
    }

    fn query_map(url: &str) -> HashMap<String, String> {
        url::Url::parse(url)
            .unwrap()
            .query_pairs()
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect()
    }

    #[test]
    fn maps_plex_track_stream_cover_and_playback() {
        let host = authenticated(MockHost::new().respond(
            "/library/metadata/101",
            metadata_response(vec![track_metadata()], Some(1)),
        ));
        let track = read_track(
            &host,
            &json!({"reference":{"source":"plex","kind":"track","id":"101"}}),
        )
        .unwrap();
        assert_eq!(track["title"], "夜航");
        assert_eq!(track["artist"], "示例歌手");
        assert_eq!(track["artists"][0]["reference"]["kind"], "artist");
        assert_eq!(track["albumReference"]["id"], "21");
        assert_eq!(track["durationMs"], 245000);
        assert_eq!(
            track["cover"]["reference"],
            "/library/metadata/21/thumb/100"
        );
        let typed: MusicTrack = serde_json::from_value(track.clone()).unwrap();
        typed.validate(&typed.reference).unwrap();

        let cover = resolve_cover(
            &host,
            &json!({"reference":"/library/metadata/21/thumb/100","size":"large"}),
        )
        .unwrap();
        let cover_url = url::Url::parse(cover["url"].as_str().unwrap()).unwrap();
        assert_eq!(cover_url.path(), "/photo/:/transcode");
        let query = query_map(cover["url"].as_str().unwrap());
        assert_eq!(
            query.get("url").map(String::as_str),
            Some("/library/metadata/21/thumb/100")
        );
        assert_eq!(query.get("width").map(String::as_str), Some("600"));
        assert_eq!(query.get("height").map(String::as_str), Some("600"));
        assert_eq!(cover["headers"][0][0], "X-Plex-Token");
        assert_eq!(cover["headers"][0][1], "token-1");
        assert!(!cover["url"].as_str().unwrap().contains("token-1"));

        let playback = resolve_playback(
            &host,
            &json!({"track":{"source":"plex","kind":"track","id":"101"},"preferredQuality":"lossless","allowDowngrade":true}),
        )
        .unwrap();
        let stream_url = url::Url::parse(playback["url"].as_str().unwrap()).unwrap();
        assert_eq!(stream_url.path(), "/library/parts/9/file.flac");
        assert_eq!(
            query_map(playback["url"].as_str().unwrap())
                .get("download")
                .map(String::as_str),
            Some("0")
        );
        assert_eq!(playback["metadata"]["actualQuality"], "原始文件");
        assert_eq!(playback["metadata"]["extent"]["kind"], "full");
        assert!(playback["headers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|pair| pair[0] == "X-Plex-Token" && pair[1] == "token-1"));
        assert!(!playback["url"].as_str().unwrap().contains("token-1"));

        let invalid = resolve_cover(
            &host,
            &json!({"reference":"https://evil.example/image.jpg","size":"large"}),
        );
        assert_eq!(invalid.unwrap_err().code, "invalidData");
    }

    #[test]
    fn search_and_library_collections_follow_page_contracts() {
        let track = json!({
            "ratingKey":"101","type":"track","title":"Song","grandparentTitle":"Artist",
            "grandparentRatingKey":"11","parentTitle":"Album","parentRatingKey":"21",
            "duration":1000
        });
        let album = json!({
            "ratingKey":"21","type":"album","title":"Album","parentTitle":"Artist",
            "parentRatingKey":"11","leafCount":3,"year":2024,"userRating":8,
            "thumb":"/library/metadata/21/thumb/1"
        });
        let playlists = json!({
            "MediaContainer":{
                "size":2,
                "totalSize":2,
                "Metadata":[
                    {
                        "ratingKey":"31","title":"Road Trip","leafCount":2,"smart":false,
                        "composite":"/library/metadata/31/composite/1","addedAt":1700000000
                    },
                    {"ratingKey":"32","title":"Smart Mix","leafCount":5,"smart":true}
                ]
            }
        });
        let host = authenticated(
            MockHost::new()
                .respond_query(
                    "/library/sections/2/all",
                    "title=song",
                    metadata_response(vec![track], Some(2)),
                )
                .respond_query(
                    "/library/sections/2/all",
                    "title=album",
                    metadata_response(vec![album], Some(1)),
                )
                .respond(
                    "/library/sections/2/all",
                    metadata_response(
                        vec![
                            json!({"ratingKey":"21","title":"Album","parentTitle":"Artist","parentRatingKey":"11"}),
                            json!({"ratingKey":"22","title":"Second","parentTitle":"Artist","parentRatingKey":"11"}),
                        ],
                        Some(3),
                    ),
                )
                .respond("/playlists", playlists),
        );

        let search_request = json!({
            "operation":"search","keyword":"song","kind":"track",
            "page":{"cursor":null,"limit":1}
        });
        let tracks = business(&host, &search_request).unwrap();
        assert_eq!(tracks["data"]["items"][0]["reference"]["id"], "101");
        assert_eq!(tracks["data"]["nextCursor"], "o:1");
        assert_business(&tracks, search_request);

        let album_request = json!({
            "operation":"search","keyword":"album","kind":"album",
            "page":{"cursor":null,"limit":30}
        });
        let albums = business(&host, &album_request).unwrap();
        assert_eq!(albums["data"]["items"][0]["name"], "Album");
        assert_eq!(albums["data"]["items"][0]["liked"], true);
        assert_business(&albums, album_request);

        let collection_request = json!({
            "operation":"libraryCollections","kind":"album","filter":"all",
            "page":{"cursor":null,"limit":2}
        });
        let collections = business(&host, &collection_request).unwrap();
        assert_eq!(collections["data"]["items"].as_array().unwrap().len(), 2);
        assert_eq!(collections["data"]["nextCursor"], "o:2");
        assert_business(&collections, collection_request);

        let playlist_request = json!({
            "operation":"libraryCollections","kind":"playlist","filter":"created",
            "page":{"cursor":null,"limit":30}
        });
        let created = business(&host, &playlist_request).unwrap();
        assert_eq!(created["data"]["items"].as_array().unwrap().len(), 1);
        assert_eq!(created["data"]["items"][0]["name"], "Road Trip");
        assert_eq!(
            created["data"]["items"][0]["cover"]["reference"],
            "/library/metadata/31/composite/1"
        );
        assert_business(&created, playlist_request);

        let suggestions_request = json!({"operation":"suggestions","keyword":"song"});
        let suggestions = business(&host, &suggestions_request).unwrap();
        assert!(suggestions["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|value| value == "Song"));
        assert_business(&suggestions, suggestions_request);

        let urls = host.urls.borrow();
        assert!(urls
            .iter()
            .any(|url| url.contains("type=10") && url.contains("title=song")));
        assert!(urls.iter().all(|url| !url.contains("token-1")));
    }

    #[test]
    fn detail_and_track_information_map_artist_and_release_metadata() {
        let host = authenticated(
            MockHost::new()
                .respond(
                    "/library/metadata/11",
                    metadata_response(
                        vec![json!({
                            "ratingKey":"11","type":"artist","title":"示例歌手",
                            "summary":"歌手简介","albumCount":2,
                            "thumb":"/library/metadata/11/thumb/1","userRating":10
                        })],
                        Some(1),
                    ),
                )
                .respond(
                    "/library/metadata/101",
                    metadata_response(vec![track_metadata()], Some(1)),
                )
                .respond(
                    "/library/metadata/21",
                    metadata_response(
                        vec![json!({
                            "ratingKey":"21","type":"album","title":"示例专辑",
                            "originallyAvailableAt":"2024-01-01"
                        })],
                        Some(1),
                    ),
                ),
        );
        let detail_request = json!({
            "operation":"detail",
            "entity":{"source":"plex","kind":"artist","id":"11"}
        });
        let detail = business(&host, &detail_request).unwrap();
        assert_eq!(detail["data"]["item"]["name"], "示例歌手");
        assert_eq!(detail["data"]["item"]["liked"], true);
        assert_eq!(detail["data"]["description"], "歌手简介");
        assert_eq!(detail["data"]["albumCount"], 2);
        assert_business(&detail, detail_request);

        let info_request = json!({
            "operation":"trackInformation",
            "track":{"source":"plex","kind":"track","id":"101"}
        });
        let info = business(&host, &info_request).unwrap();
        assert_eq!(info["data"]["albumReference"]["id"], "21");
        assert_eq!(info["data"]["artists"][0]["name"], "示例歌手");
        assert_eq!(info["data"]["publishedAt"], 1704067200000u64);
        assert_business(&info, info_request);
    }

    #[test]
    fn entity_tracks_page_albums_playlists_and_artists() {
        let host = authenticated(
            MockHost::new()
                .respond(
                    "/library/metadata/21/children",
                    metadata_response(vec![track_metadata()], Some(1)),
                )
                .respond(
                    "/playlists/31/items",
                    metadata_response(vec![track_metadata()], Some(1)),
                )
                .respond_query(
                    "/library/sections/2/all",
                    "artist.id=11",
                    metadata_response(vec![track_metadata()], Some(1)),
                ),
        );
        for entity in [
            json!({"source":"plex","kind":"album","id":"21"}),
            json!({"source":"plex","kind":"playlist","id":"31"}),
            json!({"source":"plex","kind":"artist","id":"11"}),
        ] {
            let request = json!({
                "operation":"tracks","entity":entity,
                "page":{"cursor":null,"limit":30}
            });
            let result = business(&host, &request).unwrap();
            assert_eq!(result["type"], "tracks");
            assert_eq!(result["data"]["items"][0]["reference"]["id"], "101");
            assert_eq!(result["data"]["nextCursor"], Value::Null);
            assert_business(&result, request);
        }
        let urls = host.urls.borrow();
        assert!(urls.iter().any(|url| url.contains("artist.id=11")));
        assert!(urls.iter().any(|url| url.contains("/playlists/31/items")));
    }

    #[test]
    fn album_children_inherit_container_hoisted_metadata() {
        let host = authenticated(MockHost::new().respond(
            "/library/metadata/21/children",
            json!({
                "MediaContainer":{
                    "size":1,
                    "totalSize":1,
                    "parentTitle":"示例专辑",
                    "parentRatingKey":"21",
                    "parentThumb":"/library/metadata/21/thumb/100",
                    "grandparentTitle":"示例歌手",
                    "grandparentRatingKey":"11",
                    "Metadata":[{
                        "ratingKey":"101","type":"track","title":"夜航","duration":245000
                    }]
                }
            }),
        ));
        let request = json!({
            "operation":"tracks",
            "entity":{"source":"plex","kind":"album","id":"21"},
            "page":{"cursor":null,"limit":30}
        });
        let result = business(&host, &request).unwrap();
        let track = &result["data"]["items"][0];
        assert_eq!(track["album"], "示例专辑");
        assert_eq!(track["artist"], "示例歌手");
        assert_eq!(track["artists"][0]["reference"]["id"], "11");
        assert_eq!(
            track["cover"]["reference"],
            "/library/metadata/21/thumb/100"
        );
        assert_business(&result, request);
    }

    #[test]
    fn library_tracks_and_summary_use_media_library_pages() {
        let host = authenticated(
            MockHost::new()
                .respond_query(
                    "/library/sections/2/all",
                    "userRating%3E=8",
                    metadata_response(vec![track_metadata()], Some(1)),
                )
                .respond_query(
                    "/library/sections/2/all",
                    "sort=titleSort",
                    metadata_response(vec![track_metadata()], Some(2)),
                ),
        );
        let tracks_request = json!({
            "operation":"libraryTracks",
            "page":{"cursor":null,"limit":1}
        });
        let tracks = business(&host, &tracks_request).unwrap();
        assert_eq!(tracks["data"]["items"][0]["reference"]["id"], "101");
        assert_eq!(tracks["data"]["nextCursor"], "o:1");
        assert_eq!(tracks["data"]["total"], 2);
        assert_business(&tracks, tracks_request);

        let summary_request = json!({"operation":"librarySummary"});
        let summary = business(&host, &summary_request).unwrap();
        assert_eq!(summary["data"]["account"]["reference"]["source"], "plex");
        assert_eq!(
            summary["data"]["account"]["reference"]["id"],
            credentials().account_id()
        );
        assert_eq!(summary["data"]["likedTracks"].as_array().unwrap().len(), 1);
        assert_business(&summary, summary_request);
    }

    #[test]
    fn favorites_read_pages_and_rating_writes_use_plex_user_rating() {
        let host = authenticated(
            MockHost::new()
                .respond_query(
                    "/library/sections/2/all",
                    "userRating%3E=8",
                    metadata_response(vec![track_metadata()], Some(1)),
                )
                .respond("/:/rate", json!({})),
        );

        let page_request = json!({
            "operation":"favoritesPage",
            "page":{"cursor":null,"limit":10}
        });
        let page = business(&host, &page_request).unwrap();
        assert_eq!(page["data"]["items"][0]["id"], "101");
        assert_eq!(page["data"]["nextCursor"], Value::Null);
        assert_business(&page, page_request);

        let tracks_request = json!({
            "operation":"favoritesTracks",
            "page":{"cursor":null,"limit":10}
        });
        let tracks = business(&host, &tracks_request).unwrap();
        assert_eq!(tracks["data"]["items"][0]["title"], "夜航");
        assert_eq!(tracks["data"]["total"], 1);
        assert_business(&tracks, tracks_request);

        let favorites_request = json!({"operation":"favorites"});
        let favorites = business(&host, &favorites_request).unwrap();
        assert_eq!(favorites["data"].as_array().unwrap().len(), 1);
        assert_business(&favorites, favorites_request);

        let like_request = json!({
            "operation":"setFavorite",
            "track":{"source":"plex","kind":"track","id":"101"},
            "liked":true
        });
        let liked = business(&host, &like_request).unwrap();
        assert_business(&liked, like_request);
        let unlike_request = json!({
            "operation":"setFavorite",
            "track":{"source":"plex","kind":"track","id":"101"},
            "liked":false
        });
        let unliked = business(&host, &unlike_request).unwrap();
        assert_business(&unliked, unlike_request);

        let urls = host.urls.borrow();
        assert!(urls.iter().any(|url| url.contains("userRating%3E=8")));
        let rate_urls = urls
            .iter()
            .filter(|url| url.contains("/:/rate"))
            .collect::<Vec<_>>();
        assert_eq!(rate_urls.len(), 2);
        assert_eq!(
            query_map(rate_urls[0]).get("rating").map(String::as_str),
            Some("10")
        );
        assert_eq!(
            query_map(rate_urls[1]).get("rating").map(String::as_str),
            Some("-1")
        );
        let methods = host.methods.borrow();
        assert_eq!(
            methods
                .iter()
                .filter(|method| method.as_str() == "PUT")
                .count(),
            2
        );
    }

    #[test]
    fn playlist_writes_create_update_add_remove_and_delete() {
        let host = authenticated(
            MockHost::new()
                .respond(
                    "/playlists",
                    metadata_response(
                        vec![json!({"ratingKey":"41","title":"Road Trip","leafCount":0})],
                        Some(1),
                    ),
                )
                .respond(
                    "/playlists/41",
                    metadata_response(vec![json!({"ratingKey":"41","title":"Updated"})], Some(1)),
                )
                .respond(
                    "/playlists/41/items",
                    metadata_response(
                        vec![
                            json!({"ratingKey":"101","playlistItemID":"501"}),
                            json!({"ratingKey":"101","playlistItemID":"502"}),
                        ],
                        Some(2),
                    ),
                )
                .respond("/playlists/41/items/501", json!({}))
                .respond("/playlists/41/items/502", json!({})),
        );

        let create_request = json!({
            "operation":"createPlaylist","name":"Road Trip","private":false
        });
        let created = business(&host, &create_request).unwrap();
        assert_business(&created, create_request);
        let create_url = host
            .urls
            .borrow()
            .iter()
            .find(|url| url.contains("/playlists?") && url.contains("title=Road+Trip"))
            .cloned()
            .unwrap();
        let query = query_map(&create_url);
        assert_eq!(
            query.get("uri").map(String::as_str),
            Some("server://machine-1/com.plexapp.plugins.library/library/metadata/")
        );
        assert!(host
            .methods
            .borrow()
            .last()
            .is_some_and(|method| method == "POST"));

        let playlist = json!({"source":"plex","kind":"playlist","id":"41"});
        let track = json!({"source":"plex","kind":"track","id":"101"});
        let update_request = json!({
            "operation":"updatePlaylist","playlist":playlist,
            "name":"Updated","description":"Night drive"
        });
        let updated = business(&host, &update_request).unwrap();
        assert_business(&updated, update_request);

        let add_request = json!({
            "operation":"playlistTrack","playlist":playlist,"track":track,"add":true
        });
        let added = business(&host, &add_request).unwrap();
        assert_business(&added, add_request);
        let add_url = host
            .urls
            .borrow()
            .iter()
            .rev()
            .find(|url| url.contains("/playlists/41/items?"))
            .cloned()
            .unwrap();
        assert_eq!(
            query_map(&add_url).get("uri").map(String::as_str),
            Some("server://machine-1/com.plexapp.plugins.library/library/metadata/101")
        );

        let remove_request = json!({
            "operation":"playlistTrack","playlist":playlist,"track":track,"add":false
        });
        let removed = business(&host, &remove_request).unwrap();
        assert_business(&removed, remove_request);
        assert!(host
            .urls
            .borrow()
            .iter()
            .any(|url| url.contains("/playlists/41/items/501")));
        assert!(host
            .urls
            .borrow()
            .iter()
            .any(|url| url.contains("/playlists/41/items/502")));

        let delete_request = json!({"operation":"deletePlaylist","playlist":playlist});
        let deleted = business(&host, &delete_request).unwrap();
        assert_business(&deleted, delete_request);
        let methods = host.methods.borrow();
        assert!(methods.iter().any(|method| method == "DELETE"));
    }

    #[test]
    fn playback_report_scrobbles_only_finished_natural_tracks() {
        let host = authenticated(MockHost::new().respond("/:/scrobble", json!({})));
        let ended = json!({
            "event":"ended","playSessionId":"session-1",
            "track":{"source":"plex","kind":"track","id":"101"},
            "durationMs":245000,"playedMs":244000,"wallMs":244000,
            "endReason":"natural","actualQuality":"原始文件",
            "playMode":"sequence","delivery":"stream","isPreview":false,
            "occurredAtMs":1767000000000u64
        });
        let typed: nons_music_adapter_sdk::playback_report::PlaybackReportRequest =
            serde_json::from_value(ended.clone()).unwrap();
        typed.validate(&source()).unwrap();
        report_playback(&host, &ended).unwrap();
        let urls = host.urls.borrow();
        assert_eq!(urls.len(), 1);
        assert!(urls[0].contains("/:/scrobble"));
        let query = query_map(&urls[0]);
        assert_eq!(query.get("key").map(String::as_str), Some("101"));
        assert_eq!(
            query.get("identifier").map(String::as_str),
            Some("com.plexapp.plugins.library")
        );

        let started = json!({
            "event":"started","playSessionId":"session-2",
            "track":{"source":"plex","kind":"track","id":"101"},
            "durationMs":245000,"playedMs":0,"wallMs":0,
            "actualQuality":"原始文件","playMode":"sequence","delivery":"stream",
            "isPreview":false,"occurredAtMs":1767000000000u64
        });
        report_playback(&host, &started).unwrap();
        assert_eq!(host.urls.borrow().len(), 1);
    }
}
