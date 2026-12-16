//! Catalogue details from the session, hundreds at a time.
//!
//! The Web API closes its batch endpoints to a Development Mode app, so a playlist of a hundred
//! unknown tracks cost a hundred requests there. The session's extended-metadata endpoint answers
//! five hundred tracks, albums or artists in one request of about a third of a second, and it
//! answers for Spotify's own playlists as readily as for anything else.

use std::collections::HashMap;
use std::time::Duration;

use librespot_core::SpotifyId;
use librespot_core::session::Session;
use librespot_protocol::extended_metadata::{BatchedEntityRequest, EntityRequest, ExtensionQuery};
use librespot_protocol::extension_kind::ExtensionKind;
use librespot_protocol::metadata;
use protobuf::{EnumOrUnknown, Message};

use crate::models::{
    Album, AlbumId, AlbumKind, AlbumRef, Artist, ArtistId, ArtistRef, ImageRef, Track, TrackId,
};

/// How many entities one request asks for. Five hundred answered in one go when this was
/// measured; the endpoint states no limit.
const BATCH: usize = 500;

/// What stopped a metadata request.
#[derive(Debug, thiserror::Error)]
pub enum MetaError {
    /// The session refused or could not be reached.
    #[error("the session refused: {0}")]
    Session(#[from] librespot_core::Error),
    /// The reply was not the message it should be.
    #[error("cannot read the reply: {0}")]
    Decode(#[from] protobuf::Error),
}

/// An album, and the tracks it holds in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumMeta {
    /// The album.
    pub album: Album,
    /// Its tracks, disc by disc.
    pub tracks: Vec<TrackId>,
}

/// An artist, their most played tracks and what they released.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtistMeta {
    /// The artist.
    pub artist: Artist,
    /// The tracks most played in the session's country, most played first.
    pub top: Vec<TrackId>,
    /// Their albums, then singles, then compilations, in the order Spotify lists them.
    pub releases: Vec<AlbumId>,
}

/// The details of every track in `ids` the session knows, keyed by identifier.
///
/// A track the session does not know is left out rather than failing the rest.
pub async fn tracks(
    session: &Session,
    ids: &[TrackId],
) -> Result<HashMap<TrackId, Track>, MetaError> {
    let country = session.country();
    let replies = fetch(
        session,
        ids.iter().map(TrackId::uri).collect(),
        ExtensionKind::TRACK_V4,
    )
    .await?;
    let mut out = HashMap::with_capacity(replies.len());
    for (uri, bytes) in replies {
        let Some(id) = uri.strip_prefix("spotify:track:") else {
            continue;
        };
        let track = metadata::Track::parse_from_bytes(&bytes)?;
        out.insert(TrackId(id.to_owned()), track_from(id, &track, &country));
    }
    Ok(out)
}

/// The details of every album in `ids` the session knows, with their track lists.
pub async fn albums(
    session: &Session,
    ids: &[AlbumId],
) -> Result<HashMap<AlbumId, AlbumMeta>, MetaError> {
    let replies = fetch(
        session,
        ids.iter().map(AlbumId::uri).collect(),
        ExtensionKind::ALBUM_V4,
    )
    .await?;
    let mut out = HashMap::with_capacity(replies.len());
    for (uri, bytes) in replies {
        let Some(id) = uri.strip_prefix("spotify:album:") else {
            continue;
        };
        let album = metadata::Album::parse_from_bytes(&bytes)?;
        let tracks = album
            .disc
            .iter()
            .flat_map(|disc| disc.track.iter())
            .filter_map(|track| base62(track.gid()).map(TrackId))
            .collect::<Vec<_>>();
        let album = Album {
            id: AlbumId(id.to_owned()),
            name: album.name().to_owned(),
            artists: album.artist.iter().filter_map(artist_ref).collect(),
            images: images(&album.cover_group.image),
            year: album
                .date
                .as_ref()
                .and_then(|date| u16::try_from(date.year()).ok())
                .filter(|year| *year > 0),
            total_tracks: u32::try_from(tracks.len()).unwrap_or(u32::MAX),
            kind: match album.type_() {
                metadata::album::Type::SINGLE | metadata::album::Type::EP => AlbumKind::Single,
                metadata::album::Type::COMPILATION => AlbumKind::Compilation,
                _ => AlbumKind::Album,
            },
        };
        out.insert(album.id.clone(), AlbumMeta { album, tracks });
    }
    Ok(out)
}

/// The details of every artist in `ids` the session knows.
pub async fn artists(
    session: &Session,
    ids: &[ArtistId],
) -> Result<HashMap<ArtistId, ArtistMeta>, MetaError> {
    let country = session.country();
    let replies = fetch(
        session,
        ids.iter().map(ArtistId::uri).collect(),
        ExtensionKind::ARTIST_V4,
    )
    .await?;
    let mut out = HashMap::with_capacity(replies.len());
    for (uri, bytes) in replies {
        let Some(id) = uri.strip_prefix("spotify:artist:") else {
            continue;
        };
        let artist = metadata::Artist::parse_from_bytes(&bytes)?;

        // One list per country. Take the session's own, or the first when it has none.
        let top = artist
            .top_track
            .iter()
            .find(|group| group.country() == country)
            .or_else(|| artist.top_track.first())
            .map(|group| {
                group
                    .track
                    .iter()
                    .filter_map(|track| base62(track.gid()).map(TrackId))
                    .collect()
            })
            .unwrap_or_default();

        let releases = [
            &artist.album_group,
            &artist.single_group,
            &artist.compilation_group,
        ]
        .into_iter()
        .flatten()
        // A group holds one release in its editions; the first is the one shown.
        .filter_map(|group| group.album.first())
        .filter_map(|album| base62(album.gid()).map(AlbumId))
        .collect();

        let mut portraits = images(&artist.portrait_group.image);
        if portraits.is_empty() {
            portraits = images(&artist.portrait);
        }

        out.insert(
            ArtistId(id.to_owned()),
            ArtistMeta {
                artist: Artist {
                    id: ArtistId(id.to_owned()),
                    name: artist.name().to_owned(),
                    images: portraits,
                    genres: Vec::new(),
                    followers: None,
                },
                top,
                releases,
            },
        );
    }
    Ok(out)
}

/// Asks for one extension of every URI, `BATCH` at a time, and returns each answer that came
/// back whole, keyed by the URI it describes.
async fn fetch(
    session: &Session,
    uris: Vec<String>,
    kind: ExtensionKind,
) -> Result<Vec<(String, Vec<u8>)>, MetaError> {
    let mut out = Vec::with_capacity(uris.len());
    for chunk in uris.chunks(BATCH) {
        tracing::debug!(
            endpoint = "extended-metadata",
            ?kind,
            count = chunk.len(),
            "session request"
        );
        let request = BatchedEntityRequest {
            entity_request: chunk
                .iter()
                .map(|uri| EntityRequest {
                    entity_uri: uri.clone(),
                    query: vec![ExtensionQuery {
                        extension_kind: EnumOrUnknown::new(kind),
                        ..Default::default()
                    }],
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        let response = session.spclient().get_extended_metadata(request).await?;
        for array in response.extended_metadata {
            for data in array.extension_data {
                let ok = data.header.as_ref().is_some_and(|it| it.status_code == 200);
                if let (true, Some(value)) = (ok, data.extension_data.into_option()) {
                    out.push((data.entity_uri, value.value));
                }
            }
        }
    }
    Ok(out)
}

/// A track as the interface reads it.
fn track_from(id: &str, track: &metadata::Track, country: &str) -> Track {
    let album = track.album.as_ref().and_then(|album| {
        Some(AlbumRef {
            id: AlbumId(base62(album.gid())?),
            name: album.name().to_owned(),
            images: images(&album.cover_group.image),
        })
    });
    // Audio to play, here or in another edition, and nothing barring this country.
    let has_audio = !track.file.is_empty() || !track.alternative.is_empty();
    Track {
        id: TrackId(id.to_owned()),
        name: track.name().to_owned(),
        artists: track.artist.iter().filter_map(artist_ref).collect(),
        album,
        duration: Duration::from_millis(u64::try_from(track.duration()).unwrap_or_default()),
        explicit: track.explicit(),
        playable: has_audio && allowed(&track.restriction, country),
        track_number: u32::try_from(track.number()).unwrap_or_default(),
    }
}

/// Whether `restrictions` let this country stream.
///
/// Countries come as one string of two-letter codes run together.
fn allowed(restrictions: &[metadata::Restriction], country: &str) -> bool {
    let listed = |codes: &str| {
        codes
            .as_bytes()
            .chunks(2)
            .any(|code| code == country.as_bytes())
    };
    restrictions.iter().all(|restriction| {
        if restriction.has_countries_allowed() {
            listed(restriction.countries_allowed())
        } else if restriction.has_countries_forbidden() {
            !listed(restriction.countries_forbidden())
        } else {
            true
        }
    })
}

/// An artist as a track or album names them.
fn artist_ref(artist: &metadata::Artist) -> Option<ArtistRef> {
    Some(ArtistRef {
        id: ArtistId(base62(artist.gid())?),
        name: artist.name().to_owned(),
    })
}

/// The pictures of an image group, at the sizes they state.
fn images(images: &[metadata::Image]) -> Vec<ImageRef> {
    images
        .iter()
        .map(|image| {
            let width = match image.width() {
                0 => match image.size() {
                    metadata::image::Size::SMALL => 64,
                    metadata::image::Size::DEFAULT => 300,
                    _ => 640,
                },
                width => u32::try_from(width).unwrap_or_default(),
            };
            ImageRef {
                url: format!("https://i.scdn.co/image/{}", hex(image.file_id())),
                width: Some(width),
                height: Some(width),
            }
        })
        .collect()
}

/// A raw sixteen-byte identifier in the base-62 form the rest of the application uses.
fn base62(gid: &[u8]) -> Option<String> {
    SpotifyId::from_raw(gid).ok()?.to_base62().ok()
}

/// `bytes` as lowercase hexadecimal.
fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;

    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restrictions_read_two_letter_codes() {
        let mut only_de = metadata::Restriction::new();
        only_de.set_countries_allowed("ATDECH".to_owned());
        assert!(allowed(std::slice::from_ref(&only_de), "DE"));
        assert!(!allowed(std::slice::from_ref(&only_de), "US"));
        // "TD" spans two codes and is neither.
        assert!(!allowed(std::slice::from_ref(&only_de), "TD"));

        let mut not_us = metadata::Restriction::new();
        not_us.set_countries_forbidden("US".to_owned());
        assert!(allowed(std::slice::from_ref(&not_us), "DE"));
        assert!(!allowed(&[not_us], "US"));
    }
}
