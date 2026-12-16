//! Song radio: a queue of tracks that go with one track.
//!
//! `/v1/recommendations` is closed to applications registered after November 2024, so the station
//! comes from the streaming session's station endpoint. It returns track URIs; the library reads
//! the tracks back in one batch.

use crate::api::ApiError;
use crate::models::TrackId;
use crate::session::SessionCell;

/// How many tracks a radio queue holds.
const WANTED: usize = 50;

/// Reads a radio queue for one track.
pub struct Radio {
    session: SessionCell,
}

impl Radio {
    /// Asks over this session when the Web API refuses.
    pub fn new(session: SessionCell) -> Self {
        Self { session }
    }



    /// The track identifiers the session's station endpoint returns.
    ///
    /// The reply lists the station's tracks in play order. Read that list. Walk the whole document
    /// only if the shape is not the one this expects.
    pub async fn station_ids(&self, seed: &TrackId) -> Result<Vec<TrackId>, ApiError> {
        tracing::debug!(endpoint = "station", seed = %seed.0, "session request");
        let bytes = self
            .session
            .get()
            .spclient()
            .get_apollo_station("stations", &seed.uri(), Some(WANTED), Vec::new(), true)
            .await
            .map_err(|error| ApiError::Auth(error.to_string()))?;

        let value: serde_json::Value = serde_json::from_slice(&bytes)?;
        let mut ids = match serde_json::from_value::<Station>(value.clone()) {
            Ok(station) => station
                .tracks
                .into_iter()
                .filter_map(|track| track_id_from_uri(&track.uri))
                .collect(),
            Err(error) => {
                tracing::warn!(%error, "station reply has an unexpected shape, reading every URI");
                let mut ids = Vec::new();
                collect_track_ids(&value, &mut ids);
                ids
            }
        };

        ids.retain(|id| id != seed);
        ids.dedup();
        ids.truncate(WANTED);
        Ok(ids)
    }
}

/// The station the session returns.
#[derive(serde::Deserialize)]
struct Station {
    #[serde(default)]
    tracks: Vec<StationTrack>,
}

/// One track of a station.
#[derive(serde::Deserialize)]
struct StationTrack {
    uri: String,
}

/// The track identifier in a `spotify:track:` URI.
fn track_id_from_uri(uri: &str) -> Option<TrackId> {
    let id = uri.strip_prefix("spotify:track:")?;
    (!id.is_empty()).then(|| TrackId(id.to_owned()))
}

/// Every track identifier anywhere in `value`.
///
/// The reply nests its list under keys this application does not pin down. Walk the whole document
/// and take every track URI, in the order they appear.
fn collect_track_ids(value: &serde_json::Value, out: &mut Vec<TrackId>) {
    match value {
        serde_json::Value::String(text) => {
            if let Some(id) = track_id_from_uri(text)
                && !out.contains(&id)
            {
                out.push(id);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                collect_track_ids(item, out);
            }
        }
        serde_json::Value::Object(map) => {
            for item in map.values() {
                collect_track_ids(item, out);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_every_track_uri_once_and_in_order() {
        let value = serde_json::json!({
            "mediaItems": [
                {"uri": "spotify:track:aaa"},
                {"uri": "spotify:track:bbb"},
                {"uri": "spotify:album:zzz"},
                {"uri": "spotify:track:aaa"}
            ],
            "seed": "spotify:track:seed"
        });
        let mut ids = Vec::new();
        collect_track_ids(&value, &mut ids);

        assert_eq!(
            ids,
            vec![
                TrackId("aaa".to_owned()),
                TrackId("bbb".to_owned()),
                TrackId("seed".to_owned())
            ]
        );
    }
}
