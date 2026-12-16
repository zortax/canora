//! Read-only probes of session endpoints, run from the command line.
//!
//! Each one asks the session one question and reports the shape of the answer. They exist to tell
//! which of the session's undocumented endpoints the library can be built on, and they change
//! nothing on the account.

use std::time::Instant;

use anyhow::Context as _;
use librespot_core::session::Session;
use librespot_protocol::extended_metadata::{BatchedEntityRequest, EntityRequest, ExtensionQuery};
use librespot_protocol::extension_kind::ExtensionKind;
use librespot_protocol::playlist4_external::SelectedListContent;
use protobuf::{EnumOrUnknown, Message};

/// Connects with the login on disk.
async fn session() -> anyhow::Result<Session> {
    let cache = crate::auth::open_cache().context("cannot open the cache")?;
    let login = crate::auth::connect(cache, |_| {})
        .await
        .context("cannot connect")?;
    Ok(login.session.get())
}

/// `bytes` as lowercase hexadecimal.
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Reports the decorated rootlist: whether each entry carries its revision, name, cover, length
/// and owner.
pub async fn rootlist_meta() -> anyhow::Result<()> {
    let session = session().await?;
    let started = Instant::now();
    let bytes = session.spclient().get_rootlist(0, Some(500)).await?;
    let content = SelectedListContent::parse_from_bytes(&bytes)?;
    let contents = content.contents.as_ref().context("no contents")?;
    tracing::info!(
        bytes = bytes.len(),
        took = ?started.elapsed(),
        items = contents.items.len(),
        meta = contents.meta_items.len(),
        truncated = contents.truncated(),
        revision = %hex(content.revision()),
        "rootlist"
    );
    for (item, meta) in contents.items.iter().zip(&contents.meta_items) {
        let attributes = meta.attributes.as_ref();
        tracing::info!(
            uri = %item.uri(),
            revision = %hex(meta.revision()),
            name = %attributes.map(|it| it.name()).unwrap_or_default(),
            picture = attributes.is_some_and(|it| it.has_picture()),
            sizes = attributes.map_or(0, |it| it.picture_size.len()),
            length = meta.length(),
            owner = %meta.owner_username(),
            can_edit = meta
                .capabilities
                .as_ref()
                .is_some_and(|it| it.can_edit_items()),
            status = meta.status_code(),
            "entry"
        );
    }
    Ok(())
}

/// Reports a playlist's revision as `get_playlist` states it, beside the one the rootlist states.
pub async fn revision(id: &str) -> anyhow::Result<()> {
    let session = session().await?;
    let spotify_id = librespot_core::SpotifyId::from_base62(id)?;

    let bytes = session.spclient().get_playlist(&spotify_id).await?;
    let content = SelectedListContent::parse_from_bytes(&bytes)?;
    tracing::info!(
        revision = %hex(content.revision()),
        length = content.length(),
        bytes = bytes.len(),
        "get_playlist"
    );

    let root = session.spclient().get_rootlist(0, Some(500)).await?;
    let root = SelectedListContent::parse_from_bytes(&root)?;
    let uri = format!("spotify:playlist:{id}");
    if let Some(contents) = root.contents.as_ref() {
        for (item, meta) in contents.items.iter().zip(&contents.meta_items) {
            if item.uri() == uri {
                tracing::info!(
                    revision = %hex(meta.revision()),
                    length = meta.length(),
                    equal = meta.revision() == content.revision(),
                    "rootlist"
                );
            }
        }
    }
    Ok(())
}

/// Asks for the metadata of every track id in the file at `path`, one id a line, in one batch.
pub async fn meta(path: &str, kind: &str) -> anyhow::Result<()> {
    let session = session().await?;
    let ids: Vec<String> = std::fs::read_to_string(path)?
        .lines()
        .map(str::trim)
        .filter(|it| !it.is_empty())
        .map(str::to_owned)
        .collect();
    let (prefix, extension) = match kind {
        "album" => ("spotify:album:", ExtensionKind::ALBUM_V4),
        "artist" => ("spotify:artist:", ExtensionKind::ARTIST_V4),
        _ => ("spotify:track:", ExtensionKind::TRACK_V4),
    };

    let request = BatchedEntityRequest {
        entity_request: ids
            .iter()
            .map(|id| EntityRequest {
                entity_uri: format!("{prefix}{id}"),
                query: vec![ExtensionQuery {
                    extension_kind: EnumOrUnknown::new(extension),
                    ..Default::default()
                }],
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };

    let started = Instant::now();
    let response = session.spclient().get_extended_metadata(request).await?;
    let mut answered = 0;
    let mut failed = 0;
    for array in &response.extended_metadata {
        for data in &array.extension_data {
            let header = data.header.as_ref();
            let status = header.map_or(0, |it| it.status_code);
            if status != 200 {
                failed += 1;
                continue;
            }
            answered += 1;
            if answered <= 3 {
                let value = data
                    .extension_data
                    .as_ref()
                    .map(|it| it.value.as_slice())
                    .unwrap_or_default();
                match extension {
                    ExtensionKind::TRACK_V4 => {
                        let track = librespot_protocol::metadata::Track::parse_from_bytes(value)?;
                        tracing::info!(
                            uri = %data.entity_uri,
                            etag = %header.map(|it| it.etag.as_str()).unwrap_or_default(),
                            name = %track.name(),
                            album = %track.album.name(),
                            covers = track.album.cover_group.image.len(),
                            artists = track.artist.len(),
                            duration = track.duration(),
                            files = track.file.len(),
                            "track"
                        );
                    }
                    ExtensionKind::ALBUM_V4 => {
                        let album = librespot_protocol::metadata::Album::parse_from_bytes(value)?;
                        tracing::info!(
                            uri = %data.entity_uri,
                            name = %album.name(),
                            discs = album.disc.len(),
                            covers = album.cover_group.image.len(),
                            "album"
                        );
                    }
                    _ => {
                        let artist =
                            librespot_protocol::metadata::Artist::parse_from_bytes(value)?;
                        tracing::info!(
                            uri = %data.entity_uri,
                            name = %artist.name(),
                            top = artist.top_track.len(),
                            albums = artist.album_group.len(),
                            singles = artist.single_group.len(),
                            portraits = artist.portrait_group.image.len(),
                            "artist"
                        );
                    }
                }
            }
        }
    }
    tracing::info!(
        asked = ids.len(),
        answered,
        failed,
        took = ?started.elapsed(),
        "extended metadata"
    );
    Ok(())
}

/// Reads the first page of the saved tracks from the collection service, then asks for the
/// changes since the token that page carried.
pub async fn liked_delta() -> anyhow::Result<()> {
    let session = session().await?;
    let username = session.username();

    let mut headers = http::HeaderMap::new();
    headers.insert(
        http::header::CONTENT_TYPE,
        http::HeaderValue::from_static("application/vnd.collection-v2.spotify.proto"),
    );
    headers.insert(
        http::header::ACCEPT,
        http::HeaderValue::from_static("application/vnd.collection-v2.spotify.proto"),
    );

    // PageRequest { username = 1, set = 2, pagination_token = 3, limit = 4 }
    let started = Instant::now();
    let (mut pages, mut tracks, mut others, mut next, mut token) = (0, 0, 0, String::new(), String::new());
    loop {
        let mut page = Vec::new();
        {
            let mut out = protobuf::CodedOutputStream::vec(&mut page);
            out.write_string(1, &username)?;
            out.write_string(2, "collection")?;
            if !next.is_empty() {
                out.write_string(3, &next)?;
            }
            out.write_int32(4, 300)?;
            out.flush()?;
        }
        let bytes = session
            .spclient()
            .request(
                &http::Method::POST,
                "/collection/v2/paging",
                Some(headers.clone()),
                Some(&page),
            )
            .await?;
        let (items, after, sync) = decode_page(&bytes)?;
        pages += 1;
        for (uri, _, removed) in &items {
            if uri.starts_with("spotify:track:") && !removed {
                tracks += 1;
            } else {
                others += 1;
            }
        }
        if !sync.is_empty() {
            token = sync;
        }
        if after.is_empty() || items.is_empty() {
            break;
        }
        next = after;
    }
    tracing::info!(pages, tracks, others, took = ?started.elapsed(), sync_token = %token, "paging");

    // DeltaRequest { username = 1, set = 2, last_sync_token = 3 }
    let mut delta = Vec::new();
    {
        let mut out = protobuf::CodedOutputStream::vec(&mut delta);
        out.write_string(1, &username)?;
        out.write_string(2, "collection")?;
        out.write_string(3, &token)?;
        out.flush()?;
    }
    let started = Instant::now();
    let bytes = session
        .spclient()
        .request(
            &http::Method::POST,
            "/collection/v2/delta",
            Some(headers),
            Some(&delta),
        )
        .await?;
    let (possible, items, token) = decode_delta(&bytes)?;
    tracing::info!(
        bytes = bytes.len(),
        took = ?started.elapsed(),
        possible,
        items = items.len(),
        sync_token = %token,
        "delta"
    );
    Ok(())
}

/// One collection item: its URI, when it was added, and whether it was removed.
type Item = (String, i32, bool);

/// Decodes a `PageResponse`: its items, the next page token and the sync token.
fn decode_page(bytes: &[u8]) -> anyhow::Result<(Vec<Item>, String, String)> {
    let mut input = protobuf::CodedInputStream::from_bytes(bytes);
    let (mut items, mut next, mut token) = (Vec::new(), String::new(), String::new());
    while let Some(tag) = input.read_raw_tag_or_eof()? {
        match tag >> 3 {
            1 => items.push(decode_item(&input.read_bytes()?)?),
            2 => next = input.read_string()?,
            3 => token = input.read_string()?,
            _ => input.skip_field(protobuf::rt::WireType::new(tag & 7).context("wire type")?)?,
        }
    }
    Ok((items, next, token))
}

/// Decodes a `DeltaResponse`: whether a delta was possible, its items and the new sync token.
fn decode_delta(bytes: &[u8]) -> anyhow::Result<(bool, Vec<Item>, String)> {
    let mut input = protobuf::CodedInputStream::from_bytes(bytes);
    let (mut possible, mut items, mut token) = (false, Vec::new(), String::new());
    while let Some(tag) = input.read_raw_tag_or_eof()? {
        match tag >> 3 {
            1 => possible = input.read_bool()?,
            2 => items.push(decode_item(&input.read_bytes()?)?),
            3 => token = input.read_string()?,
            _ => input.skip_field(protobuf::rt::WireType::new(tag & 7).context("wire type")?)?,
        }
    }
    Ok((possible, items, token))
}

/// Decodes a `CollectionItem`.
fn decode_item(bytes: &[u8]) -> anyhow::Result<Item> {
    let mut input = protobuf::CodedInputStream::from_bytes(bytes);
    let (mut uri, mut added, mut removed) = (String::new(), 0, false);
    while let Some(tag) = input.read_raw_tag_or_eof()? {
        match tag >> 3 {
            1 => uri = input.read_string()?,
            2 => added = input.read_int32()?,
            3 => removed = input.read_bool()?,
            _ => input.skip_field(protobuf::rt::WireType::new(tag & 7).context("wire type")?)?,
        }
    }
    Ok((uri, added, removed))
}
