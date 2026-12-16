//! The saved tracks, as the session's collection service keeps them.
//!
//! The Web API hands the saved tracks out fifty at a time, so a library of five hundred cost ten
//! requests on every start. The collection service hands out three hundred at a time, and after
//! that it answers "what changed since this token" in one request of a few dozen bytes.
//!
//! The service speaks protobuf messages librespot does not compile, so the few fields read here
//! are encoded and decoded by hand.

use librespot_core::session::Session;
use protobuf::rt::WireType;
use protobuf::{CodedInputStream, CodedOutputStream};

use crate::models::TrackId;

/// The set the saved tracks live in. It also holds saved albums, which are skipped.
const SET: &str = "collection";

/// How many items one page asks for.
const LIMIT: i32 = 300;

/// The media type both endpoints speak.
const PROTO: &str = "application/vnd.collection-v2.spotify.proto";

/// What stopped a collection request.
#[derive(Debug, thiserror::Error)]
pub enum CollectionError {
    /// The session refused or could not be reached.
    #[error("the session refused: {0}")]
    Session(#[from] librespot_core::Error),
    /// The reply was not the message it should be.
    #[error("cannot read the reply: {0}")]
    Decode(#[from] protobuf::Error),
}

/// One saved track and when it was saved, in seconds since the epoch.
pub type Saved = (TrackId, i64);

/// What changed since a sync token.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Delta {
    /// Tracks saved since, with when.
    pub added: Vec<Saved>,
    /// Tracks no longer saved.
    pub removed: Vec<TrackId>,
    /// The token to ask with next time.
    pub token: String,
}

/// Every saved track, and the token to ask for changes with.
pub async fn all(session: &Session) -> Result<(Vec<Saved>, String), CollectionError> {
    let username = session.username();
    let mut saved = Vec::new();
    let mut token = String::new();
    let mut next = String::new();
    loop {
        let mut body = Vec::new();
        {
            let mut out = CodedOutputStream::vec(&mut body);
            out.write_string(1, &username)?;
            out.write_string(2, SET)?;
            if !next.is_empty() {
                out.write_string(3, &next)?;
            }
            out.write_int32(4, LIMIT)?;
            out.flush()?;
        }
        tracing::debug!(endpoint = "collection-paging", "session request");
        let bytes = post(session, "/collection/v2/paging", &body).await?;

        let mut input = CodedInputStream::from_bytes(&bytes);
        let mut after = String::new();
        let mut items = 0;
        while let Some(tag) = input.read_raw_tag_or_eof()? {
            match tag >> 3 {
                1 => {
                    items += 1;
                    let item = item(&input.read_bytes()?)?;
                    if let (Some(id), false) = (item.id, item.removed) {
                        saved.push((id, item.added_at));
                    }
                }
                2 => after = input.read_string()?,
                3 => token = input.read_string()?,
                _ => skip(&mut input, tag)?,
            }
        }
        if after.is_empty() || items == 0 {
            break;
        }
        next = after;
    }
    Ok((saved, token))
}

/// What changed since `token`, or nothing when the service cannot say and everything must be
/// read again.
pub async fn delta(session: &Session, token: &str) -> Result<Option<Delta>, CollectionError> {
    let username = session.username();
    let mut body = Vec::new();
    {
        let mut out = CodedOutputStream::vec(&mut body);
        out.write_string(1, &username)?;
        out.write_string(2, SET)?;
        out.write_string(3, token)?;
        out.flush()?;
    }
    tracing::debug!(endpoint = "collection-delta", "session request");
    let bytes = post(session, "/collection/v2/delta", &body).await?;

    let mut input = CodedInputStream::from_bytes(&bytes);
    let mut possible = false;
    let mut delta = Delta::default();
    while let Some(tag) = input.read_raw_tag_or_eof()? {
        match tag >> 3 {
            1 => possible = input.read_bool()?,
            2 => {
                let item = item(&input.read_bytes()?)?;
                if let Some(id) = item.id {
                    if item.removed {
                        delta.removed.push(id);
                    } else {
                        delta.added.push((id, item.added_at));
                    }
                }
            }
            3 => delta.token = input.read_string()?,
            _ => skip(&mut input, tag)?,
        }
    }
    Ok(possible.then_some(delta))
}

/// Posts one protobuf message to the collection service.
async fn post(session: &Session, path: &str, body: &[u8]) -> Result<Vec<u8>, CollectionError> {
    let mut headers = http::HeaderMap::new();
    headers.insert(
        http::header::CONTENT_TYPE,
        http::HeaderValue::from_static(PROTO),
    );
    headers.insert(http::header::ACCEPT, http::HeaderValue::from_static(PROTO));
    Ok(session
        .spclient()
        .request(&http::Method::POST, path, Some(headers), Some(body))
        .await?
        .to_vec())
}

/// One item of the set, as far as this reads it.
struct Item {
    /// The track, or nothing for an album.
    id: Option<TrackId>,
    /// When it was saved.
    added_at: i64,
    /// Whether this records its removal.
    removed: bool,
}

/// Decodes a `CollectionItem { uri = 1, added_at = 2, is_removed = 3 }`.
fn item(bytes: &[u8]) -> Result<Item, protobuf::Error> {
    let mut input = CodedInputStream::from_bytes(bytes);
    let mut item = Item {
        id: None,
        added_at: 0,
        removed: false,
    };
    while let Some(tag) = input.read_raw_tag_or_eof()? {
        match tag >> 3 {
            1 => {
                item.id = input
                    .read_string()?
                    .strip_prefix("spotify:track:")
                    .map(|id| TrackId(id.to_owned()));
            }
            2 => item.added_at = i64::from(input.read_int32()?),
            3 => item.removed = input.read_bool()?,
            _ => skip(&mut input, tag)?,
        }
    }
    Ok(item)
}

/// Skips a field this does not read.
fn skip(input: &mut CodedInputStream<'_>, tag: u32) -> Result<(), protobuf::Error> {
    match WireType::new(tag & 7) {
        Some(wire) => input.skip_field(wire),
        None => Err(protobuf::Error::from(std::io::Error::other(
            "unknown wire type",
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_album_is_read_and_left_out() {
        let mut bytes = Vec::new();
        {
            let mut out = CodedOutputStream::vec(&mut bytes);
            out.write_string(1, "spotify:album:abc").unwrap();
            out.write_int32(2, 7).unwrap();
            out.flush().unwrap();
        }
        let read = item(&bytes).unwrap();
        assert!(read.id.is_none());
        assert_eq!(read.added_at, 7);

        let mut bytes = Vec::new();
        {
            let mut out = CodedOutputStream::vec(&mut bytes);
            out.write_string(1, "spotify:track:xyz").unwrap();
            out.write_bool(3, true).unwrap();
            out.flush().unwrap();
        }
        let read = item(&bytes).unwrap();
        assert_eq!(read.id, Some(TrackId("xyz".to_owned())));
        assert!(read.removed);
    }
}
