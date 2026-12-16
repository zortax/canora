//! A track's lyrics, from the streaming session.
//!
//! The Web API offers no lyrics. The session's `color-lyrics` endpoint answers with what the
//! Spotify apps show: the lines with the moment each starts, from the provider Spotify licenses
//! them from. It times lines only: the per-syllable field is there and always empty.

use serde::Deserialize;

use crate::api::ApiError;
use crate::models::{LyricLine, Lyrics, TrackId};
use crate::session::SessionCell;

/// The reply, as far as it is read.
#[derive(Deserialize)]
struct Reply {
    lyrics: Body,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Body {
    #[serde(default)]
    sync_type: String,
    #[serde(default)]
    provider: String,
    #[serde(default)]
    provider_display_name: String,
    #[serde(default)]
    lines: Vec<Line>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Line {
    /// Milliseconds, sent as text.
    #[serde(default)]
    start_time_ms: String,
    #[serde(default)]
    words: String,
}

/// Reads the reply's bytes.
pub fn parse(bytes: &[u8]) -> Result<Lyrics, serde_json::Error> {
    let reply: Reply = serde_json::from_slice(bytes)?;
    let body = reply.lyrics;
    let synced = body.sync_type == "LINE_SYNCED" || body.sync_type == "SYLLABLE_SYNCED";
    let provider = if body.provider_display_name.is_empty() {
        body.provider
    } else {
        body.provider_display_name
    };
    let lines = body
        .lines
        .into_iter()
        .map(|line| LyricLine {
            start_ms: if synced {
                line.start_time_ms.parse().unwrap_or(0)
            } else {
                0
            },
            words: line.words,
        })
        .collect();
    Ok(Lyrics {
        synced,
        provider,
        lines,
    })
}

/// The lyrics of `id`, or `None` when Spotify has none for it.
pub async fn read(session: &SessionCell, id: &TrackId) -> Result<Option<Lyrics>, ApiError> {
    let track = librespot_core::SpotifyId::from_base62(&id.0).map_err(|_| ApiError::Status {
        status: 400,
        message: format!("not a track id: {}", id.0),
    })?;
    tracing::debug!(endpoint = "lyrics", track = %id.0, "session request");
    match session.get().spclient().get_lyrics(&track).await {
        Ok(bytes) => Ok(Some(parse(&bytes)?)),
        Err(error) if error.kind == librespot_core::error::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(ApiError::Auth(error.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn reads_synced_lines_and_the_display_name() {
        let reply = br#"{"lyrics":{"syncType":"LINE_SYNCED","provider":"MusixMatch",
            "providerDisplayName":"Musixmatch","lines":[
            {"startTimeMs":"11560","words":"First","syllables":[],"endTimeMs":"0"},
            {"startTimeMs":"16310","words":"\u266a"}]},"colors":{}}"#;
        let lyrics = parse(reply).unwrap();
        assert!(lyrics.synced);
        assert_eq!(lyrics.provider, "Musixmatch");
        assert_eq!(lyrics.lines[0].start_ms, 11_560);
        assert!(lyrics.lines[1].is_gap());
    }
}
