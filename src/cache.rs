//! The local copy of the library.
//!
//! Everything the interface shows is kept here, so a second start draws a full window before it
//! has said a word to Spotify. Nothing here is authoritative: a sync replaces it, and a row that
//! disagrees with Spotify is stale rather than wrong.
//!
//! The queries go through `sqlx`'s macros, so every statement is checked against the schema the
//! migrations build. A column that moves is a build error.

use std::path::Path;

use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::{Pool, Sqlite};

use crate::models::{
    Album, AlbumRef, ArtistRef, ImageRef, Lyrics, Playlist, PlaylistId, PlaylistKind, Track,
    TrackId, UserProfile,
};

/// The name the saved tracks are filed under.
///
/// Saved tracks are a list like any other here, and Spotify gives them no identifier, so they take
/// one that no playlist can have.
const LIKED: &str = "~liked";

/// What the sidebar's own reading is filed under.
pub const LIBRARY: &str = "~library";

/// When a list was last checked and read, and the version it was read at.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListState {
    /// What Spotify said the list was at when it was last read. Empty when it offers nothing.
    pub version: String,
    /// When Spotify was last asked whether it changed, in seconds since the epoch.
    pub checked_at: i64,
    /// When it was last read, in seconds since the epoch. Zero for a list never read.
    pub fetched_at: i64,
}

impl ListState {
    /// Whether the list was checked within the last `within`.
    #[must_use]
    pub fn checked_within(&self, within: std::time::Duration) -> bool {
        within_of(self.checked_at, within)
    }

    /// Whether the list was read within the last `within`.
    #[must_use]
    pub fn fetched_within(&self, within: std::time::Duration) -> bool {
        within_of(self.fetched_at, within)
    }
}

/// Whether `at` lies within the last `within`.
fn within_of(at: i64, within: std::time::Duration) -> bool {
    let age = now().saturating_sub(at);
    at > 0 && age >= 0 && age < i64::try_from(within.as_secs()).unwrap_or(i64::MAX)
}

/// What stopped the cache.
#[derive(Debug, thiserror::Error)]
pub enum CacheError {
    /// The database could not be opened or read.
    #[error("library cache: {0}")]
    Db(#[from] sqlx::Error),
    /// The migrations could not be applied.
    #[error("library cache migration: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),
    /// The cache directory is unusable.
    #[error(transparent)]
    Config(#[from] crate::config::ConfigError),
}

/// The library, as it was last read.
#[derive(Debug)]
pub struct Cache {
    pool: Pool<Sqlite>,
}

impl Cache {
    /// Opens the cache under the application's cache directory.
    ///
    /// Applies any migration the file has not seen. A cache that cannot be opened is reported, and
    /// the caller carries on without one.
    pub async fn open() -> Result<Self, CacheError> {
        let path = crate::config::cache_dir()?.join("library.db");
        Self::open_at(&path).await
    }

    /// Opens the cache at `path`.
    pub async fn open_at(path: &Path) -> Result<Self, CacheError> {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            // The cache is read far more than it is written, and a reader must never wait for a
            // writer to finish.
            .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
            .foreign_keys(true);

        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(options)
            .await?;

        sqlx::migrate!("./migrations").run(&pool).await?;
        Ok(Self { pool })
    }

    // -- playlists ---------------------------------------------------------------------------

    /// Every playlist, in the order the sidebar shows them.
    pub async fn playlists(&self) -> Vec<Playlist> {
        let rows = sqlx::query!(
            r#"
            SELECT id, name, description, kind, owner_name, total_tracks, snapshot_id, images,
                   revision, can_edit
            FROM playlist
            ORDER BY position
            "#
        )
        .fetch_all(&self.pool)
        .await;

        match rows {
            Ok(rows) => rows
                .into_iter()
                .map(|row| Playlist {
                    id: Some(PlaylistId(row.id)),
                    name: row.name,
                    kind: if row.kind == "owned" {
                        PlaylistKind::Owned
                    } else {
                        PlaylistKind::Followed {
                            owner_name: row.owner_name,
                        }
                    },
                    description: row.description,
                    images: images_from(&row.images),
                    total_tracks: row.total_tracks as u32,
                    snapshot_id: row.snapshot_id,
                    revision: row.revision,
                    can_edit: row.can_edit != 0,
                })
                .collect(),
            Err(error) => {
                tracing::warn!(%error, "cannot read the playlists from the cache");
                Vec::new()
            }
        }
    }

    /// Writes `playlists` in this order, keeping what each incoming one does not state.
    ///
    /// A playlist the rootlist describes arrives with no cover when it shows a mosaic, and with
    /// its owner's account name rather than their display name; the cached ones stay. With
    /// `prune`, every playlist not in `playlists` goes, with its tracks: `playlists` is then the
    /// whole library.
    pub async fn merge_playlists(&self, playlists: &[Playlist], prune: bool) {
        let result = async {
            let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
            if prune {
                let keep: Vec<&str> = playlists
                    .iter()
                    .filter_map(|it| it.id.as_ref().map(PlaylistId::as_str))
                    .collect();
                let keep = serde_json::to_string(&keep).unwrap_or_else(|_| "[]".to_owned());
                sqlx::query!(
                    "DELETE FROM playlist_track WHERE playlist_id IN
                       (SELECT id FROM playlist WHERE id NOT IN (SELECT value FROM json_each(?)))",
                    keep
                )
                .execute(&mut *tx)
                .await?;
                sqlx::query!(
                    "DELETE FROM list_state WHERE key IN
                       (SELECT id FROM playlist WHERE id NOT IN (SELECT value FROM json_each(?)))",
                    keep
                )
                .execute(&mut *tx)
                .await?;
                sqlx::query!(
                    "DELETE FROM playlist WHERE id NOT IN (SELECT value FROM json_each(?))",
                    keep
                )
                .execute(&mut *tx)
                .await?;
            }

            for (position, playlist) in playlists.iter().enumerate() {
                let Some(id) = playlist.id.as_ref() else {
                    continue;
                };
                write_playlist(&mut tx, id, playlist, position as i64).await?;
            }

            tx.commit().await?;
            Ok::<(), sqlx::Error>(())
        }
        .await;

        if let Err(error) = result {
            tracing::warn!(%error, "cannot keep the playlists");
        }
    }

    /// Writes one playlist where it already sits, or at the end when it is new.
    pub async fn put_playlist(&self, playlist: &Playlist) {
        let Some(id) = playlist.id.as_ref() else {
            return;
        };
        let result = async {
            let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
            let key = id.as_str();
            let position = sqlx::query_scalar!(
                r#"SELECT COALESCE(
                     (SELECT position FROM playlist WHERE id = ?),
                     (SELECT MAX(position) + 1 FROM playlist),
                     0) AS "position!: i64""#,
                key
            )
            .fetch_one(&mut *tx)
            .await?;
            write_playlist(&mut tx, id, playlist, position).await?;
            tx.commit().await?;
            Ok::<(), sqlx::Error>(())
        }
        .await;
        if let Err(error) = result {
            tracing::warn!(%error, "cannot keep the playlist");
        }
    }

    /// Takes the covers and owners' display names the Web API states, leaving everything else
    /// as the rootlist put it.
    pub async fn put_covers(&self, playlists: &[Playlist]) {
        let result = async {
            let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
            for playlist in playlists {
                let Some(id) = playlist.id.as_ref() else {
                    continue;
                };
                let id = id.as_str();
                let images = images_to(&playlist.images);
                let owner = match &playlist.kind {
                    PlaylistKind::Followed { owner_name } => owner_name.as_str(),
                    _ => "",
                };
                sqlx::query!(
                    "UPDATE playlist SET
                        images = CASE WHEN ? = '[]' THEN images ELSE ? END,
                        owner_name = CASE WHEN ? = '' THEN owner_name ELSE ? END
                     WHERE id = ?",
                    images,
                    images,
                    owner,
                    owner,
                    id
                )
                .execute(&mut *tx)
                .await?;
            }
            tx.commit().await?;
            Ok::<(), sqlx::Error>(())
        }
        .await;
        if let Err(error) = result {
            tracing::warn!(%error, "cannot keep the covers");
        }
    }

    /// Forgets one playlist and its tracks.
    pub async fn remove_playlist(&self, id: &PlaylistId) {
        let key = id.as_str();
        let result = async {
            let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
            sqlx::query!("DELETE FROM playlist_track WHERE playlist_id = ?", key)
                .execute(&mut *tx)
                .await?;
            sqlx::query!("DELETE FROM list_state WHERE key = ?", key)
                .execute(&mut *tx)
                .await?;
            sqlx::query!("DELETE FROM playlist WHERE id = ?", key)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            Ok::<(), sqlx::Error>(())
        }
        .await;
        if let Err(error) = result {
            tracing::warn!(%error, "cannot forget the playlist");
        }
    }

    // -- how the library is arranged -----------------------------------------------------------

    /// The arrangement, as it was last read. Empty when nothing has been read yet.
    pub async fn layout(&self) -> Vec<crate::api::direct::Entry> {
        use crate::api::direct::Entry;
        use std::collections::HashMap;

        let rows =
            sqlx::query!("SELECT kind, id, name, folder_id FROM library_entry ORDER BY position")
                .fetch_all(&self.pool)
                .await;

        let Ok(rows) = rows else {
            return Vec::new();
        };

        // Where each folder sits, so a playlist naming one goes straight into it.
        let mut entries: Vec<Entry> = Vec::new();
        let mut folders: HashMap<String, usize> = HashMap::new();

        for row in rows {
            if row.kind == "folder" {
                folders.insert(row.id.clone(), entries.len());
                entries.push(Entry::Folder {
                    id: row.id,
                    name: row.name,
                    playlists: Vec::new(),
                });
                continue;
            }

            let id = PlaylistId(row.id);
            match row
                .folder_id
                .and_then(|folder| folders.get(&folder).copied())
            {
                Some(at) => {
                    if let Some(Entry::Folder { playlists, .. }) = entries.get_mut(at) {
                        playlists.push(id);
                    }
                }
                None => entries.push(Entry::Playlist(id)),
            }
        }
        entries
    }

    /// Replaces the arrangement.
    pub async fn put_layout(&self, entries: &[crate::api::direct::Entry]) {
        use crate::api::direct::Entry;

        let result = async {
            let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
            sqlx::query!("DELETE FROM library_entry")
                .execute(&mut *tx)
                .await?;

            let mut position = 0_i64;
            for entry in entries {
                match entry {
                    Entry::Playlist(id) => {
                        let id = id.as_str();
                        sqlx::query!(
                            "INSERT INTO library_entry (position, kind, id, name, folder_id)
                             VALUES (?, 'playlist', ?, '', NULL)",
                            position,
                            id
                        )
                        .execute(&mut *tx)
                        .await?;
                        position += 1;
                    }
                    Entry::Folder {
                        id,
                        name,
                        playlists,
                    } => {
                        sqlx::query!(
                            "INSERT INTO library_entry (position, kind, id, name, folder_id)
                             VALUES (?, 'folder', ?, ?, NULL)",
                            position,
                            id,
                            name
                        )
                        .execute(&mut *tx)
                        .await?;
                        position += 1;

                        for playlist in playlists {
                            let playlist = playlist.as_str();
                            sqlx::query!(
                                "INSERT INTO library_entry (position, kind, id, name, folder_id)
                                 VALUES (?, 'playlist', ?, '', ?)",
                                position,
                                playlist,
                                id
                            )
                            .execute(&mut *tx)
                            .await?;
                            position += 1;
                        }
                    }
                }
            }

            tx.commit().await?;
            Ok::<(), sqlx::Error>(())
        }
        .await;

        if let Err(error) = result {
            tracing::warn!(%error, "cannot keep how the library is arranged");
        }
    }

    // -- tracks ------------------------------------------------------------------------------

    /// The tracks of one list, in order.
    pub async fn tracks(&self, list: &ListKey) -> Vec<Track> {
        if *list == ListKey::Liked {
            return self.liked_tracks().await;
        }
        let key = list.as_str();
        let rows = sqlx::query!(
            r#"
            SELECT t.id, t.name, t.artists, t.album_id, t.album_name, t.album_images,
                   t.duration_ms, t.explicit, t.playable, t.track_number
            FROM playlist_track pt
            JOIN track t ON t.id = pt.track_id
            WHERE pt.playlist_id = ?
            ORDER BY pt.position
            "#,
            key
        )
        .fetch_all(&self.pool)
        .await;

        match rows {
            Ok(rows) => rows
                .into_iter()
                .map(|row| Track {
                    id: TrackId(row.id),
                    name: row.name,
                    artists: artists_from(&row.artists),
                    album: row.album_id.map(|id| AlbumRef {
                        id: crate::models::AlbumId(id),
                        name: row.album_name,
                        images: images_from(&row.album_images),
                    }),
                    duration: std::time::Duration::from_millis(row.duration_ms as u64),
                    explicit: row.explicit != 0,
                    playable: row.playable != 0,
                    track_number: row.track_number as u32,
                })
                .collect(),
            Err(error) => {
                tracing::warn!(%error, "cannot read the tracks from the cache");
                Vec::new()
            }
        }
    }

    /// Replaces the tracks of one list. Says whether they were kept: a list that was not must
    /// not be marked as read, or it would pass for current until Spotify changes it.
    pub async fn put_tracks(&self, list: &ListKey, tracks: &[Track]) -> bool {
        let key = list.as_str();
        let result = async {
            let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
            sqlx::query!("DELETE FROM playlist_track WHERE playlist_id = ?", key)
                .execute(&mut *tx)
                .await?;

            for (position, track) in tracks.iter().enumerate() {
                write_track(&mut tx, track).await?;

                let id = track.id.as_str();
                let position = position as i64;
                sqlx::query!(
                    "INSERT INTO playlist_track (playlist_id, position, track_id) VALUES (?, ?, ?)",
                    key,
                    position,
                    id,
                )
                .execute(&mut *tx)
                .await?;
            }

            tx.commit().await?;
            Ok::<(), sqlx::Error>(())
        }
        .await;

        if let Err(error) = &result {
            tracing::warn!(%error, "cannot keep the tracks");
        }
        result.is_ok()
    }

    // -- who is signed in ----------------------------------------------------------------------

    /// Who was signed in when the window last closed.
    ///
    /// The header shows this before the account has been read again, so a run that starts without
    /// a network still says whose library it is showing.
    pub async fn profile(&self) -> Option<UserProfile> {
        let row = sqlx::query!(
            "SELECT id, display_name, product, images FROM account WHERE only_row = 1"
        )
        .fetch_optional(&self.pool)
        .await;

        match row {
            Ok(Some(row)) => Some(UserProfile {
                id: crate::models::UserId(row.id),
                display_name: row.display_name,
                images: images_from(&row.images),
                product: row.product,
            }),
            Ok(None) => None,
            Err(error) => {
                tracing::warn!(%error, "cannot read the account from the cache");
                None
            }
        }
    }

    /// Remembers who is signed in.
    pub async fn put_profile(&self, profile: &UserProfile) {
        let id = profile.id.as_str();
        let images = images_to(&profile.images);
        let result = sqlx::query!(
            "INSERT INTO account (only_row, id, display_name, product, images)
             VALUES (1, ?, ?, ?, ?)
             ON CONFLICT(only_row) DO UPDATE SET
                 id = excluded.id,
                 display_name = excluded.display_name,
                 product = excluded.product,
                 images = excluded.images",
            id,
            profile.display_name,
            profile.product,
            images
        )
        .execute(&self.pool)
        .await;

        if let Err(error) = result {
            tracing::warn!(%error, "cannot keep the account");
        }
    }

    /// The tracks out of `ids` this cache already holds.
    ///
    /// Tracks are kept by identifier rather than by list, so a track read for one playlist is
    /// known to every other. This is what keeps the playlists Spotify makes cheap: the Web API
    /// serves those one track at a time, and most of a station or a weekly mix is music the
    /// account has already seen.
    pub async fn known_tracks(&self, ids: &[TrackId]) -> std::collections::HashMap<TrackId, Track> {
        let mut found = std::collections::HashMap::new();
        // SQLite takes a limited number of bound values, so ask in batches.
        //
        // Built rather than written out: the number of identifiers decides the number of
        // placeholders, so this is the one statement here the query macros cannot check. A builder
        // keeps the text to literals and everything else to a binding.
        for chunk in ids.chunks(400) {
            let mut builder = sqlx::QueryBuilder::<Sqlite>::new(
                "SELECT id, name, artists, album_id, album_name, album_images, duration_ms, \
                 explicit, playable, track_number FROM track WHERE id IN (",
            );
            let mut list = builder.separated(", ");
            for id in chunk {
                list.push_bind(id.as_str());
            }
            list.push_unseparated(")");

            match builder.build().fetch_all(&self.pool).await {
                Ok(rows) => {
                    use sqlx::Row as _;
                    for row in rows {
                        let id: String = row.get("id");
                        let album_id: Option<String> = row.get("album_id");
                        let album_name: String = row.get("album_name");
                        let album_images: String = row.get("album_images");
                        let duration: i64 = row.get("duration_ms");
                        let explicit: i64 = row.get("explicit");
                        let playable: i64 = row.get("playable");
                        let number: i64 = row.get("track_number");
                        let artists: String = row.get("artists");
                        let track = Track {
                            id: TrackId(id.clone()),
                            name: row.get("name"),
                            artists: artists_from(&artists),
                            album: album_id.map(|id| AlbumRef {
                                id: crate::models::AlbumId(id),
                                name: album_name,
                                images: images_from(&album_images),
                            }),
                            duration: std::time::Duration::from_millis(
                                u64::try_from(duration).unwrap_or_default(),
                            ),
                            explicit: explicit != 0,
                            playable: playable != 0,
                            track_number: u32::try_from(number).unwrap_or_default(),
                        };
                        found.insert(TrackId(id), track);
                    }
                }
                Err(error) => tracing::warn!(%error, "cannot read tracks from the cache"),
            }
        }
        found
    }

    /// Writes tracks that belong to no list of their own.
    ///
    /// A station and a playlist Spotify makes are read track by track. Keeping each one means the
    /// next list holding it costs nothing.
    pub async fn put_known_tracks(&self, tracks: &[Track]) {
        let result = async {
            let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
            for track in tracks {
                write_track(&mut tx, track).await?;
            }
            tx.commit().await?;
            Ok::<(), sqlx::Error>(())
        }
        .await;

        if let Err(error) = result {
            tracing::warn!(%error, "cannot keep the tracks");
        }
    }

    /// The saved tracks whose details are known, most recently saved first.
    async fn liked_tracks(&self) -> Vec<Track> {
        let rows = sqlx::query!(
            r#"
            SELECT t.id, t.name, t.artists, t.album_id, t.album_name, t.album_images,
                   t.duration_ms, t.explicit, t.playable, t.track_number
            FROM saved_track s
            JOIN track t ON t.id = s.track_id
            ORDER BY s.added_at DESC, s.track_id
            "#
        )
        .fetch_all(&self.pool)
        .await;

        match rows {
            Ok(rows) => rows
                .into_iter()
                .map(|row| Track {
                    id: TrackId(row.id),
                    name: row.name,
                    artists: artists_from(&row.artists),
                    album: row.album_id.map(|id| AlbumRef {
                        id: crate::models::AlbumId(id),
                        name: row.album_name,
                        images: images_from(&row.album_images),
                    }),
                    duration: std::time::Duration::from_millis(row.duration_ms as u64),
                    explicit: row.explicit != 0,
                    playable: row.playable != 0,
                    track_number: row.track_number as u32,
                })
                .collect(),
            Err(error) => {
                tracing::warn!(%error, "cannot read the saved tracks from the cache");
                Vec::new()
            }
        }
    }

    // -- freshness ---------------------------------------------------------------------------

    /// When `key` was last checked and read.
    pub async fn list_state(&self, key: &str) -> ListState {
        let row = sqlx::query!(
            "SELECT version, checked_at, fetched_at FROM list_state WHERE key = ?",
            key
        )
        .fetch_optional(&self.pool)
        .await;
        match row {
            Ok(Some(row)) => ListState {
                version: row.version,
                checked_at: row.checked_at,
                fetched_at: row.fetched_at,
            },
            Ok(None) => ListState::default(),
            Err(error) => {
                tracing::warn!(%error, %key, "cannot read when the list was last read");
                ListState::default()
            }
        }
    }

    /// Records that Spotify was asked about `key` and said nothing changed.
    pub async fn mark_checked(&self, key: &str) {
        let now = now();
        let result = sqlx::query!(
            "INSERT INTO list_state (key, checked_at) VALUES (?, ?)
             ON CONFLICT(key) DO UPDATE SET checked_at = excluded.checked_at",
            key,
            now
        )
        .execute(&self.pool)
        .await;
        if let Err(error) = result {
            tracing::warn!(%error, %key, "cannot record the check");
        }
    }

    /// Records that `key` was read at `version`.
    pub async fn mark_fetched(&self, key: &str, version: &str) {
        let now = now();
        let result = sqlx::query!(
            "INSERT INTO list_state (key, version, checked_at, fetched_at) VALUES (?, ?, ?, ?)
             ON CONFLICT(key) DO UPDATE SET
                version = excluded.version,
                checked_at = excluded.checked_at,
                fetched_at = excluded.fetched_at",
            key,
            version,
            now,
            now
        )
        .execute(&self.pool)
        .await;
        if let Err(error) = result {
            tracing::warn!(%error, %key, "cannot record the reading");
        }
    }

    /// One stored value, such as the saved tracks' sync token.
    pub async fn value(&self, key: &str) -> Option<String> {
        sqlx::query_scalar!("SELECT value FROM kv WHERE key = ?", key)
            .fetch_optional(&self.pool)
            .await
            .inspect_err(|error| tracing::warn!(%error, %key, "cannot read a stored value"))
            .ok()
            .flatten()
    }

    /// Stores one value.
    pub async fn set_value(&self, key: &str, value: &str) {
        let result = sqlx::query!(
            "INSERT INTO kv (key, value) VALUES (?, ?)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            key,
            value
        )
        .execute(&self.pool)
        .await;
        if let Err(error) = result {
            tracing::warn!(%error, %key, "cannot store a value");
        }
    }

    // -- lyrics ------------------------------------------------------------------------------

    /// The lyrics kept for `id`, and when Spotify was asked for them. `None` inside means Spotify
    /// had none then; `None` outside, that it was never asked.
    pub async fn lyrics(&self, id: &TrackId) -> Option<(Option<Lyrics>, i64)> {
        let row = sqlx::query!(
            "SELECT body, fetched_at FROM lyrics WHERE track_id = ?",
            id.0
        )
        .fetch_optional(&self.pool)
        .await
        .inspect_err(|error| tracing::warn!(%error, "cannot read lyrics"))
        .ok()
        .flatten()?;
        if row.body.is_empty() {
            return Some((None, row.fetched_at));
        }
        match serde_json::from_str(&row.body) {
            Ok(lyrics) => Some((Some(lyrics), row.fetched_at)),
            // Kept in a shape this build no longer reads: as good as never asked.
            Err(_) => None,
        }
    }

    /// Keeps what Spotify said about `id`'s lyrics.
    pub async fn put_lyrics(&self, id: &TrackId, lyrics: Option<&Lyrics>) {
        let body = lyrics
            .and_then(|it| serde_json::to_string(it).ok())
            .unwrap_or_default();
        let now = now();
        let result = sqlx::query!(
            "INSERT INTO lyrics (track_id, body, fetched_at) VALUES (?, ?, ?)
             ON CONFLICT(track_id) DO UPDATE SET
                body = excluded.body,
                fetched_at = excluded.fetched_at",
            id.0,
            body,
            now
        )
        .execute(&self.pool)
        .await;
        if let Err(error) = result {
            tracing::warn!(%error, "cannot keep lyrics");
        }
    }

    // -- saved tracks ------------------------------------------------------------------------

    /// Every saved track, most recently saved first.
    pub async fn saved(&self) -> Vec<TrackId> {
        match sqlx::query!("SELECT track_id FROM saved_track ORDER BY added_at DESC, track_id")
            .fetch_all(&self.pool)
            .await
        {
            Ok(rows) => rows.into_iter().map(|row| TrackId(row.track_id)).collect(),
            Err(error) => {
                tracing::warn!(%error, "cannot read the saved tracks from the cache");
                Vec::new()
            }
        }
    }

    /// The saved tracks whose details have not been read yet.
    pub async fn saved_unknown(&self) -> Vec<TrackId> {
        match sqlx::query!(
            "SELECT s.track_id FROM saved_track s
             LEFT JOIN track t ON t.id = s.track_id
             WHERE t.id IS NULL"
        )
        .fetch_all(&self.pool)
        .await
        {
            Ok(rows) => rows.into_iter().map(|row| TrackId(row.track_id)).collect(),
            Err(error) => {
                tracing::warn!(%error, "cannot read which saved tracks lack details");
                Vec::new()
            }
        }
    }

    /// Records one track as saved now, or as no longer saved.
    pub async fn set_saved(&self, id: &TrackId, saved: bool) {
        let key = id.as_str();
        let now = now();
        let result = if saved {
            sqlx::query!(
                "INSERT INTO saved_track (track_id, added_at) VALUES (?, ?)
                 ON CONFLICT DO NOTHING",
                key,
                now
            )
            .execute(&self.pool)
            .await
        } else {
            sqlx::query!("DELETE FROM saved_track WHERE track_id = ?", key)
                .execute(&self.pool)
                .await
        };
        if let Err(error) = result {
            tracing::warn!(%error, "cannot record whether the track is saved");
        }
    }

    /// Applies a change to the saved tracks: `added` with when each was saved, and `removed`.
    ///
    /// With `whole`, `added` is every saved track and anything else is dropped.
    pub async fn apply_saved(&self, added: &[(TrackId, i64)], removed: &[TrackId], whole: bool) {
        let result = async {
            let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
            if whole {
                sqlx::query!("DELETE FROM saved_track")
                    .execute(&mut *tx)
                    .await?;
            }
            for id in removed {
                let id = id.as_str();
                sqlx::query!("DELETE FROM saved_track WHERE track_id = ?", id)
                    .execute(&mut *tx)
                    .await?;
            }
            for (id, at) in added {
                let id = id.as_str();
                sqlx::query!(
                    "INSERT INTO saved_track (track_id, added_at) VALUES (?, ?)
                     ON CONFLICT(track_id) DO UPDATE SET added_at = excluded.added_at",
                    id,
                    at
                )
                .execute(&mut *tx)
                .await?;
            }
            tx.commit().await?;
            Ok::<(), sqlx::Error>(())
        }
        .await;
        if let Err(error) = result {
            tracing::warn!(%error, "cannot keep the saved tracks");
        }
    }

    // -- albums and artists ------------------------------------------------------------------

    /// One album and its tracks, when it was read before.
    pub async fn album(&self, id: &crate::models::AlbumId) -> Option<(Album, Vec<Track>)> {
        let key = id.as_str();
        let row = sqlx::query!(
            "SELECT id, name, artists, images, year, kind, total_tracks FROM album WHERE id = ?",
            key
        )
        .fetch_optional(&self.pool)
        .await
        .inspect_err(|error| tracing::warn!(%error, "cannot read the album from the cache"))
        .ok()??;
        let album = Album {
            id: crate::models::AlbumId(row.id),
            name: row.name,
            artists: artists_from(&row.artists),
            images: images_from(&row.images),
            year: row.year.and_then(|year| u16::try_from(year).ok()),
            total_tracks: u32::try_from(row.total_tracks).unwrap_or_default(),
            kind: kind_from(&row.kind),
        };
        let list = ListKey::Album(id.0.clone());
        // An album recorded only as an artist's release has no tracks kept yet.
        if self.list_state(&list.as_str()).await.fetched_at == 0 {
            return None;
        }
        let tracks = self.tracks(&list).await;
        Some((album, tracks))
    }

    /// Keeps one album and its tracks.
    pub async fn put_album(&self, album: &Album, tracks: &[Track]) {
        self.put_albums(std::slice::from_ref(album)).await;
        let list = ListKey::Album(album.id.0.clone());
        if self.put_tracks(&list, tracks).await {
            self.mark_fetched(&list.as_str(), "").await;
        }
    }

    /// Keeps the albums, without their tracks.
    pub async fn put_albums(&self, albums: &[Album]) {
        let result = async {
            let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
            for album in albums {
                write_album(&mut tx, album).await?;
            }
            tx.commit().await?;
            Ok::<(), sqlx::Error>(())
        }
        .await;
        if let Err(error) = result {
            tracing::warn!(%error, "cannot keep the albums");
        }
    }

    /// One artist, their releases and their most played tracks, when they were read before.
    pub async fn artist(
        &self,
        id: &crate::models::ArtistId,
    ) -> Option<(crate::models::Artist, Vec<Album>, Vec<Track>)> {
        let key = id.as_str();
        let row = sqlx::query!("SELECT id, name, images FROM artist WHERE id = ?", key)
            .fetch_optional(&self.pool)
            .await
            .inspect_err(|error| tracing::warn!(%error, "cannot read the artist from the cache"))
            .ok()??;
        let artist = crate::models::Artist {
            id: crate::models::ArtistId(row.id),
            name: row.name,
            images: images_from(&row.images),
            genres: Vec::new(),
            followers: None,
        };
        let releases = sqlx::query!(
            "SELECT a.id, a.name, a.artists, a.images, a.year, a.kind, a.total_tracks
             FROM artist_release r JOIN album a ON a.id = r.album_id
             WHERE r.artist_id = ?
             ORDER BY r.position",
            key
        )
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|row| Album {
            id: crate::models::AlbumId(row.id),
            name: row.name,
            artists: artists_from(&row.artists),
            images: images_from(&row.images),
            year: row.year.and_then(|year| u16::try_from(year).ok()),
            total_tracks: u32::try_from(row.total_tracks).unwrap_or_default(),
            kind: kind_from(&row.kind),
        })
        .collect();
        let top = self.tracks(&ListKey::Artist(id.0.clone())).await;
        Some((artist, releases, top))
    }

    /// Keeps one artist with their releases, which must be kept already, and top tracks.
    pub async fn put_artist(
        &self,
        artist: &crate::models::Artist,
        releases: &[crate::models::AlbumId],
        top: &[Track],
    ) {
        let result = async {
            let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
            let id = artist.id.as_str();
            let images = images_to(&artist.images);
            sqlx::query!(
                "INSERT INTO artist (id, name, images) VALUES (?, ?, ?)
                 ON CONFLICT(id) DO UPDATE SET name = excluded.name, images = excluded.images",
                id,
                artist.name,
                images
            )
            .execute(&mut *tx)
            .await?;
            sqlx::query!("DELETE FROM artist_release WHERE artist_id = ?", id)
                .execute(&mut *tx)
                .await?;
            for (position, album) in releases.iter().enumerate() {
                let album = album.as_str();
                let position = position as i64;
                sqlx::query!(
                    "INSERT INTO artist_release (artist_id, position, album_id) VALUES (?, ?, ?)",
                    id,
                    position,
                    album
                )
                .execute(&mut *tx)
                .await?;
            }
            tx.commit().await?;
            Ok::<(), sqlx::Error>(())
        }
        .await;
        if let Err(error) = result {
            tracing::warn!(%error, "cannot keep the artist");
            return;
        }
        let list = ListKey::Artist(artist.id.0.clone());
        if self.put_tracks(&list, top).await {
            self.mark_fetched(&list.as_str(), "").await;
        }
    }
}

/// Writes one album's own details.
async fn write_album(
    tx: &mut sqlx::Transaction<'_, Sqlite>,
    album: &Album,
) -> Result<(), sqlx::Error> {
    let id = album.id.as_str();
    let artists = artists_to(&album.artists);
    let images = images_to(&album.images);
    let year = album.year.map(i64::from);
    let kind = match album.kind {
        crate::models::AlbumKind::Album => "album",
        crate::models::AlbumKind::Single => "single",
        crate::models::AlbumKind::Compilation => "compilation",
    };
    let total = i64::from(album.total_tracks);
    sqlx::query!(
        "INSERT INTO album (id, name, artists, images, year, kind, total_tracks)
         VALUES (?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(id) DO UPDATE SET
            name = excluded.name, artists = excluded.artists, images = excluded.images,
            year = excluded.year, kind = excluded.kind, total_tracks = excluded.total_tracks",
        id,
        album.name,
        artists,
        images,
        year,
        kind,
        total
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// The kind of album a stored word names.
fn kind_from(kind: &str) -> crate::models::AlbumKind {
    match kind {
        "single" => crate::models::AlbumKind::Single,
        "compilation" => crate::models::AlbumKind::Compilation,
        _ => crate::models::AlbumKind::Album,
    }
}

/// Writes one playlist at `position`, keeping the cached cover and owner name when the incoming
/// copy states none.
async fn write_playlist(
    tx: &mut sqlx::Transaction<'_, Sqlite>,
    id: &PlaylistId,
    playlist: &Playlist,
    position: i64,
) -> Result<(), sqlx::Error> {
    let id = id.as_str();
    let (kind, owner) = match &playlist.kind {
        PlaylistKind::Owned => ("owned", String::new()),
        PlaylistKind::Followed { owner_name } => ("followed", owner_name.clone()),
        PlaylistKind::Liked => return Ok(()),
    };
    let images = images_to(&playlist.images);
    let total = i64::from(playlist.total_tracks);
    let can_edit = i64::from(playlist.can_edit);

    sqlx::query!(
        r#"
        INSERT INTO playlist
            (id, name, description, kind, owner_name, total_tracks, snapshot_id, position, images,
             revision, can_edit)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT(id) DO UPDATE SET
            name = excluded.name,
            description = CASE WHEN excluded.description = '' THEN playlist.description
                               ELSE excluded.description END,
            kind = excluded.kind,
            owner_name = CASE WHEN playlist.owner_name <> '' AND excluded.owner_name <> 'Spotify'
                              THEN playlist.owner_name ELSE excluded.owner_name END,
            total_tracks = excluded.total_tracks,
            snapshot_id = COALESCE(excluded.snapshot_id, playlist.snapshot_id),
            position = excluded.position,
            images = CASE WHEN excluded.images = '[]' THEN playlist.images ELSE excluded.images END,
            revision = CASE WHEN excluded.revision = '' THEN playlist.revision
                            ELSE excluded.revision END,
            can_edit = excluded.can_edit
        "#,
        id,
        playlist.name,
        playlist.description,
        kind,
        owner,
        total,
        playlist.snapshot_id,
        position,
        images,
        playlist.revision,
        can_edit,
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Writes one track, replacing what was known about it.
async fn write_track(
    tx: &mut sqlx::Transaction<'_, Sqlite>,
    track: &Track,
) -> Result<(), sqlx::Error> {
    let id = track.id.as_str();
    let artists = artists_to(&track.artists);
    let album_id = track.album.as_ref().map(|album| album.id.0.clone());
    let album_name = track
        .album
        .as_ref()
        .map(|album| album.name.clone())
        .unwrap_or_default();
    let album_images = track
        .album
        .as_ref()
        .map(|album| images_to(&album.images))
        .unwrap_or_else(|| "[]".to_owned());
    let duration = track.duration.as_millis().min(i64::MAX as u128) as i64;
    let explicit = i64::from(track.explicit);
    let playable = i64::from(track.playable);
    let number = i64::from(track.track_number);

    sqlx::query!(
        r#"
        INSERT INTO track
            (id, name, artists, album_id, album_name, album_images, duration_ms,
             explicit, playable, track_number)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT(id) DO UPDATE SET
            name = excluded.name,
            artists = excluded.artists,
            album_id = excluded.album_id,
            album_name = excluded.album_name,
            album_images = excluded.album_images,
            duration_ms = excluded.duration_ms,
            explicit = excluded.explicit,
            playable = excluded.playable,
            track_number = excluded.track_number
        "#,
        id,
        track.name,
        artists,
        album_id,
        album_name,
        album_images,
        duration,
        explicit,
        playable,
        number,
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Which list a set of tracks belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListKey {
    /// The saved tracks.
    Liked,
    /// One playlist.
    Playlist(String),
    /// One album.
    Album(String),
    /// An artist's most played tracks.
    Artist(String),
    /// The station built around one track.
    Radio(String),
}

impl ListKey {
    /// The text this list is filed under.
    #[must_use]
    pub fn as_str(&self) -> String {
        match self {
            Self::Liked => LIKED.to_owned(),
            Self::Playlist(id) => id.clone(),
            Self::Album(id) => format!("album:{id}"),
            Self::Artist(id) => format!("artist:{id}"),
            Self::Radio(id) => format!("radio:{id}"),
        }
    }
}

/// Seconds since the epoch, for a sync mark.
fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_secs().min(i64::MAX as u64) as i64)
        .unwrap_or_default()
}

/// Pictures, as one column.
fn images_to(images: &[ImageRef]) -> String {
    let rows: Vec<_> = images
        .iter()
        .map(|image| (image.url.as_str(), image.width, image.height))
        .collect();
    serde_json::to_string(&rows).unwrap_or_else(|_| "[]".to_owned())
}

/// Pictures, read back.
fn images_from(text: &str) -> Vec<ImageRef> {
    serde_json::from_str::<Vec<(String, Option<u32>, Option<u32>)>>(text)
        .unwrap_or_default()
        .into_iter()
        .map(|(url, width, height)| ImageRef { url, width, height })
        .collect()
}

/// Artists, as one column.
fn artists_to(artists: &[ArtistRef]) -> String {
    let rows: Vec<_> = artists
        .iter()
        .map(|artist| (artist.id.0.as_str(), artist.name.as_str()))
        .collect();
    serde_json::to_string(&rows).unwrap_or_else(|_| "[]".to_owned())
}

/// Artists, read back.
fn artists_from(text: &str) -> Vec<ArtistRef> {
    serde_json::from_str::<Vec<(String, String)>>(text)
        .unwrap_or_default()
        .into_iter()
        .map(|(id, name)| ArtistRef {
            id: crate::models::ArtistId(id),
            name,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A track called `name`, for a test.
    fn track(name: &str) -> Track {
        Track {
            id: TrackId(name.to_owned()),
            name: name.to_owned(),
            artists: vec![ArtistRef {
                id: crate::models::ArtistId("art".to_owned()),
                name: "Artist".to_owned(),
            }],
            album: Some(AlbumRef {
                id: crate::models::AlbumId("alb".to_owned()),
                name: "Album".to_owned(),
                images: vec![ImageRef {
                    url: "cover".to_owned(),
                    width: Some(64),
                    height: Some(64),
                }],
            }),
            duration: std::time::Duration::from_secs(180),
            explicit: false,
            playable: true,
            track_number: 1,
        }
    }

    /// A cache in a file of its own, removed when the test ends.
    async fn open() -> (Cache, tempdir::Dir) {
        let dir = tempdir::Dir::new();
        let cache = Cache::open_at(&dir.path().join("test.db"))
            .await
            .expect("the cache opens");
        (cache, dir)
    }

    /// The smallest temporary directory that serves.
    mod tempdir {
        use std::path::{Path, PathBuf};

        /// A directory removed when it is dropped.
        pub struct Dir(PathBuf);

        impl Dir {
            /// Makes one under the system's temporary directory.
            pub fn new() -> Self {
                static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                let count = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let path = std::env::temp_dir()
                    .join(format!("canora-test-{}-{count}", std::process::id()));
                std::fs::create_dir_all(&path).expect("the directory is made");
                Self(path)
            }

            /// Where it is.
            pub fn path(&self) -> &Path {
                &self.0
            }
        }

        impl Drop for Dir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
    }

    #[tokio::test]
    async fn keeps_playlists_in_order() {
        let (cache, _dir) = open().await;
        let playlists = vec![
            Playlist {
                id: Some(PlaylistId("one".to_owned())),
                name: "One".to_owned(),
                kind: PlaylistKind::Owned,
                description: String::new(),
                images: Vec::new(),
                total_tracks: 3,
                snapshot_id: Some("s".to_owned()),
                revision: "r1".to_owned(),
                can_edit: true,
            },
            Playlist {
                id: Some(PlaylistId("two".to_owned())),
                name: "Two".to_owned(),
                kind: PlaylistKind::Followed {
                    owner_name: "Spotify".to_owned(),
                },
                description: String::new(),
                images: Vec::new(),
                total_tracks: 0,
                snapshot_id: None,
                revision: String::new(),
                can_edit: false,
            },
        ];

        cache.merge_playlists(&playlists, true).await;
        let read = cache.playlists().await;

        assert_eq!(read.len(), 2);
        assert_eq!(read[0].name, "One");
        assert!(read[0].kind.is_editable());
        assert!(
            !read[1].kind.is_editable(),
            "a followed playlist stays read-only"
        );

        // A later reading with no cover and without the second playlist keeps the first one's
        // revision and drops the second.
        let mut again = playlists[0].clone();
        again.images = Vec::new();
        again.revision = String::new();
        cache
            .merge_playlists(std::slice::from_ref(&again), true)
            .await;
        let read = cache.playlists().await;
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].revision, "r1");
    }

    #[tokio::test]
    async fn keeps_tracks_in_order_with_their_album() {
        let (cache, _dir) = open().await;
        let tracks = vec![track("a"), track("b"), track("c")];

        cache
            .put_tracks(&ListKey::Playlist("p".to_owned()), &tracks)
            .await;
        let read = cache.tracks(&ListKey::Playlist("p".to_owned())).await;

        let names: Vec<_> = read.iter().map(|it| it.name.as_str()).collect();
        assert_eq!(names, vec!["a", "b", "c"]);
        assert_eq!(read[0].artist_line(), "Artist");
        assert_eq!(
            read[0].album.as_ref().map(|it| it.images.len()),
            Some(1),
            "a cover survives the round trip"
        );
    }

    #[tokio::test]
    async fn replacing_a_list_drops_what_left_it() {
        let (cache, _dir) = open().await;
        let key = ListKey::Playlist("p".to_owned());

        cache.put_tracks(&key, &[track("a"), track("b")]).await;
        cache.put_tracks(&key, &[track("a")]).await;

        assert_eq!(cache.tracks(&key).await.len(), 1);
    }

    #[tokio::test]
    async fn remembers_which_tracks_are_saved() {
        let (cache, _dir) = open().await;
        cache
            .apply_saved(
                &[(TrackId("a".to_owned()), 1), (TrackId("b".to_owned()), 2)],
                &[],
                true,
            )
            .await;
        assert_eq!(
            cache.saved().await,
            vec![TrackId("b".to_owned()), TrackId("a".to_owned())],
            "the most recently saved comes first"
        );

        cache.set_saved(&TrackId("a".to_owned()), false).await;
        let saved = cache.saved().await;
        assert_eq!(saved, vec![TrackId("b".to_owned())]);
    }

    #[tokio::test]
    async fn two_lists_do_not_mix() {
        let (cache, _dir) = open().await;
        cache
            .put_tracks(&ListKey::Playlist("one".to_owned()), &[track("a")])
            .await;
        cache
            .put_tracks(
                &ListKey::Playlist("two".to_owned()),
                &[track("b"), track("c")],
            )
            .await;

        assert_eq!(
            cache
                .tracks(&ListKey::Playlist("one".to_owned()))
                .await
                .len(),
            1
        );
        assert_eq!(
            cache
                .tracks(&ListKey::Playlist("two".to_owned()))
                .await
                .len(),
            2
        );
    }
}
