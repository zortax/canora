//! The library, kept locally and asked about only when it may have changed.
//!
//! Every view draws from the cache at once. This decides when Spotify is asked anything, and asks
//! the cheapest question that can tell: the rootlist states a revision for every playlist, the
//! collection service states what changed in the saved tracks since a token, and albums never
//! change. A list is read again only when its version moved.
//!
//! Each kind of reading runs once at a time. A second caller waits for the first one's answer
//! rather than asking again. Whatever a reading changes is announced on [`Library::subscribe`], and
//! the interface reads the cache again from there.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::{BoxFuture, FutureExt as _, Shared};
use tokio::sync::broadcast;

use crate::api::radio::Radio;
use crate::api::{ApiClient, collection, direct, meta};
use crate::cache::{Cache, LIBRARY, ListKey};
use crate::models::{
    Album, AlbumId, Artist, ArtistId, Lyrics, Playlist, PlaylistId, PlaylistKind, Track, TrackId,
};
use crate::session::SessionCell;

/// How long a reading waits for the session before it goes on without.
const SESSION_WAIT: Duration = Duration::from_secs(8);

/// How soon the library may be asked about again, unless asked by hand.
const LIBRARY_GAP: Duration = Duration::from_secs(60);

/// How soon the saved tracks may be asked about again, unless asked by hand.
const LIKED_GAP: Duration = Duration::from_secs(60);

/// How soon an open playlist may be asked about again, unless asked by hand.
const PLAYLIST_GAP: Duration = Duration::from_secs(30);

/// How soon a playlist the rootlist does not describe may be read again.
///
/// Opened from search or a link, it has no revision to compare without reading it.
const STRAY_GAP: Duration = Duration::from_secs(10 * 60);

/// How long a Spotify-made playlist stands on its revision alone.
///
/// The ones made for this person state a revision that changes when they are remade; the others
/// may not, so they are read again at least this often.
const MADE_BACKSTOP: Duration = Duration::from_secs(6 * 60 * 60);

/// How long an artist's page stands.
const ARTIST_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// How long a station stands.
const RADIO_AGE: Duration = Duration::from_secs(6 * 60 * 60);

/// How long Spotify's word that a track has no lyrics is believed. Lyrics are added to old tracks
/// now and then; lyrics once read are kept for good.
const NO_LYRICS_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// How soon the playlists' covers may be read from the Web API again.
const COVERS_GAP: Duration = Duration::from_secs(10 * 60);

/// Where the saved tracks' sync token is kept.
const LIKED_TOKEN: &str = "liked_sync_token";

/// What the covers reading is filed under.
const COVERS: &str = "~covers";

/// What the saved tracks' reading is filed under.
const LIKED: &str = "~liked";

/// Why a reading was asked for. A reading asked for by hand skips the waits between readings and
/// reads every list it touches, whatever its version says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// A view opened, the window regained focus, or the session came up.
    Open,
    /// The person pressed sync.
    Manual,
}

/// What a reading changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// The playlists or their arrangement.
    Library,
    /// The saved tracks.
    Liked,
    /// One list's tracks, by its key.
    List(String),
}

/// A reading in flight, shared by everyone waiting for it.
type Flight = Shared<BoxFuture<'static, Result<(), String>>>;

/// The library, kept locally.
pub struct Library {
    session: SessionCell,
    api: Arc<ApiClient>,
    cache: Arc<Cache>,
    radio: Arc<Radio>,
    changes: broadcast::Sender<Change>,
    flights: Mutex<HashMap<String, Flight>>,
    /// Whether the session is connected. A reading waits for it: one sent earlier fails, and
    /// its fallback reads the slow way what the session would have answered in one request.
    live: tokio::sync::watch::Sender<bool>,
    /// Where readings run. A reading is a task of its own, not part of the view that asked: a
    /// view that closes mid-write would otherwise leave a transaction open and the database
    /// locked until its connection is next used.
    runtime: Option<tokio::runtime::Handle>,
}

impl Library {
    /// A library over these sources.
    pub fn new(
        session: SessionCell,
        api: Arc<ApiClient>,
        cache: Arc<Cache>,
        radio: Arc<Radio>,
    ) -> Arc<Self> {
        let (changes, _) = broadcast::channel(64);
        let runtime = tokio::runtime::Handle::try_current().ok();
        if runtime.is_none() {
            tracing::warn!("no runtime to read the library on; readings run where they are asked");
        }
        Arc::new(Self {
            session,
            api,
            cache,
            radio,
            changes,
            flights: Mutex::new(HashMap::new()),
            live: tokio::sync::watch::Sender::new(false),
            runtime,
        })
    }

    /// Starts `work` as a task of its own, now, and hands back its result once it is done.
    /// Dropping what this returns leaves the work running.
    fn start<T: Send + 'static>(
        &self,
        work: impl Future<Output = Result<T, String>> + Send + 'static,
    ) -> BoxFuture<'static, Result<T, String>> {
        match &self.runtime {
            Some(runtime) => {
                let task = runtime.spawn(work);
                async move { task.await.map_err(|it| it.to_string())? }.boxed()
            }
            None => work.boxed(),
        }
    }

    /// Records that the session came up or went away.
    pub fn set_live(&self, live: bool) {
        self.live.send_replace(live);
    }

    /// Waits until the session is connected, or a few seconds at most. A session that does not
    /// come up leaves the reading to its Web API fallback, which still works without it.
    async fn ready(&self) {
        let mut live = self.live.subscribe();
        let _ = tokio::time::timeout(SESSION_WAIT, live.wait_for(|live| *live)).await;
    }

    /// Every change from now on.
    pub fn subscribe(&self) -> broadcast::Receiver<Change> {
        self.changes.subscribe()
    }

    /// Announces a change. Nobody listening is not a fault.
    fn announce(&self, change: Change) {
        let _ = self.changes.send(change);
    }

    /// Runs `work` under `key`, or joins the run already under way.
    async fn once<F>(&self, key: String, work: F) -> Result<(), String>
    where
        F: Future<Output = Result<(), String>> + Send + 'static,
    {
        let flight = {
            let mut flights = self.flights.lock().unwrap_or_else(|it| it.into_inner());
            flights
                .entry(key.clone())
                .or_insert_with(|| self.start(work).shared())
                .clone()
        };
        let result = flight.clone().await;
        let mut flights = self.flights.lock().unwrap_or_else(|it| it.into_inner());
        // Only the run this caller joined is cleared: a newer one under the key stays.
        if flights.get(&key).is_some_and(|it| it.ptr_eq(&flight)) {
            flights.remove(&key);
        }
        result
    }

    // -- the playlists -----------------------------------------------------------------------

    /// Brings the playlists and their arrangement up to date.
    pub async fn sync_library(self: &Arc<Self>, why: Why) -> Result<(), String> {
        let this = self.clone();
        self.once(
            LIBRARY.to_owned(),
            async move { this.read_library(why).await },
        )
        .await
    }

    async fn read_library(&self, why: Why) -> Result<(), String> {
        if why == Why::Open
            && self
                .cache
                .list_state(LIBRARY)
                .await
                .checked_within(LIBRARY_GAP)
        {
            return Ok(());
        }

        self.ready().await;
        let before: HashMap<PlaylistId, Playlist> = self
            .cache
            .playlists()
            .await
            .into_iter()
            .filter_map(|it| Some((it.id.clone()?, it)))
            .collect();

        let Some(root) = direct::rootlist(&self.session.get()).await else {
            // The session cannot say. The Web API lists the playlists, without folders.
            let playlists = self.api.my_playlists().await.map_err(|it| it.to_string())?;
            self.cache.merge_playlists(&playlists, true).await;
            self.cache.mark_fetched(LIBRARY, "").await;
            self.announce(Change::Library);
            return Ok(());
        };

        if why == Why::Open && self.cache.list_state(LIBRARY).await.version == root.revision {
            self.cache.mark_checked(LIBRARY).await;
            return Ok(());
        }

        // A playlist with no cover of its own shows a mosaic only the Web API states. Ask it once
        // when such a playlist is new or changed, and not again for a while.
        let wants_covers = root.playlists.iter().any(|it| {
            it.images.is_empty()
                && it.id.as_ref().is_some_and(|id| {
                    before
                        .get(id)
                        .is_none_or(|old| old.images.is_empty() || old.revision != it.revision)
                })
        });

        self.cache.merge_playlists(&root.playlists, true).await;
        self.cache.put_layout(&root.entries).await;

        if wants_covers
            && !self
                .cache
                .list_state(COVERS)
                .await
                .checked_within(COVERS_GAP)
        {
            match self.api.my_playlists().await {
                Ok(web) => {
                    self.cache.put_covers(&web).await;
                    self.cache.mark_fetched(COVERS, "").await;
                }
                Err(error) => tracing::info!(%error, "cannot read the playlists' covers"),
            }
        }

        self.cache.mark_fetched(LIBRARY, &root.revision).await;
        self.announce(Change::Library);
        Ok(())
    }

    /// Brings one playlist's tracks up to date.
    ///
    /// A playlist whose revision is the one it was read at is not read again.
    pub async fn sync_playlist(self: &Arc<Self>, id: PlaylistId, why: Why) -> Result<(), String> {
        let this = self.clone();
        self.once(format!("playlist:{id}"), async move {
            this.read_playlist(&id, why).await
        })
        .await
    }

    async fn read_playlist(&self, id: &PlaylistId, why: Why) -> Result<(), String> {
        let key = id.0.clone();
        let state = self.cache.list_state(&key).await;
        let mut known = None;
        for playlist in self.cache.playlists().await {
            if playlist.id.as_ref() == Some(id) {
                known = Some(playlist);
                break;
            }
        }

        if why == Why::Open && state.fetched_at > 0 {
            if state.checked_within(PLAYLIST_GAP) {
                return Ok(());
            }
            // Decided before anything is awaited, so no borrow of the playlist is held across.
            let revision = known
                .as_ref()
                .map(|it| it.revision.clone())
                .unwrap_or_default();
            let made = known.as_ref().is_some_and(|it| {
                matches!(&it.kind, PlaylistKind::Followed { owner_name } if owner_name == "Spotify")
            });
            let current = if revision.is_empty() {
                // Not in the rootlist: no revision to compare without reading it.
                state.fetched_within(STRAY_GAP)
            } else {
                revision == state.version && (!made || state.fetched_within(MADE_BACKSTOP))
            };
            if current {
                if !revision.is_empty() {
                    self.cache.mark_checked(&key).await;
                }
                return Ok(());
            }
        }

        self.ready().await;
        let session = self.session.get();
        let (tracks, version) = match direct::listing(&session, id).await {
            Some(listing) => {
                // Compare like with like: the rootlist's revision when it states one, since that
                // is what the next check compares against.
                let version = known
                    .as_ref()
                    .map(|it| it.revision.clone())
                    .filter(|it| !it.is_empty())
                    .unwrap_or(listing.revision);
                (self.tracks(&listing.tracks).await, version)
            }
            None => (self.web_playlist(id).await?, String::new()),
        };

        if !self
            .cache
            .put_tracks(&ListKey::Playlist(key.clone()), &tracks)
            .await
        {
            return Err("cannot keep the playlist".to_owned());
        }
        self.cache.mark_fetched(&key, &version).await;
        self.announce(Change::List(key));
        Ok(())
    }

    /// Every track of a playlist from the Web API, for when the session will not serve it.
    async fn web_playlist(&self, id: &PlaylistId) -> Result<Vec<Track>, String> {
        let mut all = Vec::new();
        let mut offset = 0;
        loop {
            let page = self
                .api
                .playlist_tracks(id, offset)
                .await
                .map_err(|it| it.to_string())?;
            let more = page.has_more();
            offset = page.next_offset();
            all.extend(page.items);
            if !more {
                return Ok(all);
            }
        }
    }

    // -- the saved tracks --------------------------------------------------------------------

    /// Brings the saved tracks up to date.
    pub async fn sync_liked(self: &Arc<Self>, why: Why) -> Result<(), String> {
        let this = self.clone();
        self.once(LIKED.to_owned(), async move { this.read_liked(why).await })
            .await
    }

    async fn read_liked(&self, why: Why) -> Result<(), String> {
        let state = self.cache.list_state(LIKED).await;
        if why == Why::Open && state.checked_within(LIKED_GAP) {
            return Ok(());
        }
        self.ready().await;
        let token = self.cache.value(LIKED_TOKEN).await.unwrap_or_default();

        let changed = match self.read_liked_from(self.session.get(), token, why).await {
            Ok(changed) => changed,
            Err(error) => {
                tracing::info!(%error, "the collection service cannot say, asking the Web API");
                self.read_liked_from_web().await?
            }
        };

        // Details for tracks saved on another device, before the list shows them.
        let unknown = self.cache.saved_unknown().await;
        let filled = !unknown.is_empty();
        if filled {
            self.tracks(&unknown).await;
        }

        self.cache.mark_fetched(LIKED, "").await;
        if changed || filled || state.fetched_at == 0 {
            self.announce(Change::Liked);
            self.announce(Change::List(ListKey::Liked.as_str()));
        }
        Ok(())
    }

    /// Reads what changed since `token` from the collection service, or everything. Returns
    /// whether anything changed.
    async fn read_liked_from(
        &self,
        session: librespot_core::session::Session,
        token: String,
        why: Why,
    ) -> Result<bool, collection::CollectionError> {
        if !token.is_empty()
            && why == Why::Open
            && let Some(delta) = collection::delta(&session, &token).await?
        {
            let changed = !delta.added.is_empty() || !delta.removed.is_empty();
            if changed {
                self.cache
                    .apply_saved(&delta.added, &delta.removed, false)
                    .await;
            }
            if !delta.token.is_empty() {
                self.cache.set_value(LIKED_TOKEN, &delta.token).await;
            }
            return Ok(changed);
        }
        let (saved, token) = collection::all(&session).await?;
        self.cache.apply_saved(&saved, &[], true).await;
        if !token.is_empty() {
            self.cache.set_value(LIKED_TOKEN, &token).await;
        }
        Ok(true)
    }

    /// Reads the saved tracks from the Web API: the newest page, and the rest only when the
    /// newest page or the count disagrees with the cache.
    async fn read_liked_from_web(&self) -> Result<bool, String> {
        let cached = self.cache.saved().await;
        let first = self
            .api
            .saved_tracks(0)
            .await
            .map_err(|it| it.to_string())?;
        let head: Vec<&TrackId> = first.items.iter().map(|it| &it.id).collect();
        let same = first.total as usize == cached.len()
            && cached.iter().take(head.len()).eq(head.iter().copied());
        if same {
            return Ok(false);
        }

        let mut all = first.items;
        let mut offset = first.offset.saturating_add(first.covered);
        let mut more = first.covered > 0 && offset < first.total;
        while more {
            let page = self
                .api
                .saved_tracks(offset)
                .await
                .map_err(|it| it.to_string())?;
            more = page.has_more();
            offset = page.next_offset();
            all.extend(page.items);
        }
        self.cache.put_known_tracks(&all).await;
        // The Web API states the order, not the times. Count down from now to keep the order.
        let now = now();
        let saved: Vec<_> = all
            .iter()
            .enumerate()
            .map(|(at, track)| {
                (
                    track.id.clone(),
                    now - i64::try_from(at).unwrap_or(i64::MAX),
                )
            })
            .collect();
        self.cache.apply_saved(&saved, &[], true).await;
        Ok(true)
    }

    /// Saves or unsaves one track, on Spotify and here.
    pub async fn set_saved(&self, id: &TrackId, on: bool) -> Result<(), String> {
        let result = if on {
            self.api.save_tracks(std::slice::from_ref(id)).await
        } else {
            self.api.unsave_tracks(std::slice::from_ref(id)).await
        };
        result.map_err(|it| it.to_string())?;
        // The saved list shows only tracks whose details are kept. One saved from search or a
        // station may be new here; this reads it from the cache when it is not.
        if on {
            self.tracks(std::slice::from_ref(id)).await;
        }
        self.cache.set_saved(id, on).await;
        self.announce(Change::List(ListKey::Liked.as_str()));
        Ok(())
    }

    /// Makes a playlist, on Spotify and here. Spotify lists a new playlist first, and so does
    /// the sidebar.
    pub async fn create_playlist(&self, name: &str) -> Result<Playlist, String> {
        let playlist = self
            .api
            .create_playlist(name)
            .await
            .map_err(|it| it.to_string())?;
        if let Some(id) = &playlist.id {
            self.cache.put_playlist(&playlist).await;
            let mut layout = self.cache.layout().await;
            layout.insert(0, direct::Entry::Playlist(id.clone()));
            self.cache.put_layout(&layout).await;
            self.announce(Change::Library);
        }
        Ok(playlist)
    }

    /// Adds `track` to the end of a playlist, on Spotify and here.
    pub async fn add_to_playlist(&self, id: &PlaylistId, track: &TrackId) -> Result<(), String> {
        self.api
            .add_tracks(id, std::slice::from_ref(track), None)
            .await
            .map_err(|it| it.to_string())?;
        let added = self.tracks(std::slice::from_ref(track)).await;
        self.edit_playlist(id, 1, |tracks| tracks.extend(added))
            .await;
        Ok(())
    }

    /// Takes every copy of `track` out of a playlist, on Spotify and here.
    pub async fn remove_from_playlist(
        &self,
        id: &PlaylistId,
        track: &TrackId,
    ) -> Result<(), String> {
        self.api
            .remove_tracks(id, std::slice::from_ref(track), None)
            .await
            .map_err(|it| it.to_string())?;
        self.edit_playlist(id, -1, |tracks| tracks.retain(|it| it.id != *track))
            .await;
        Ok(())
    }

    /// Applies an edit Spotify accepted to the kept copy of a playlist and its count.
    ///
    /// Spotify takes a moment to agree with itself, so the copy is not read again now. The
    /// playlist's revision changes with the edit, and the next check reads it once it has.
    ///
    /// `change` is the count's change for a playlist whose tracks were never read here.
    async fn edit_playlist(
        &self,
        id: &PlaylistId,
        change: i64,
        edit: impl FnOnce(&mut Vec<Track>),
    ) {
        let key = id.0.clone();
        let list = ListKey::Playlist(key.clone());
        let mut total = None;
        // A list never read stays unread: a copy holding only the edit would pass for the whole.
        if self.cache.list_state(&key).await.fetched_at > 0 {
            let mut tracks = self.cache.tracks(&list).await;
            edit(&mut tracks);
            total = Some(tracks.len());
            if self.cache.put_tracks(&list, &tracks).await {
                self.announce(Change::List(key));
            }
        }
        let mut playlist = None;
        for it in self.cache.playlists().await {
            if it.id.as_ref() == Some(id) {
                playlist = Some(it);
                break;
            }
        }
        if let Some(mut playlist) = playlist {
            let total = total.map_or_else(
                || (i64::from(playlist.total_tracks) + change).max(0),
                |it| i64::try_from(it).unwrap_or(i64::MAX),
            );
            playlist.total_tracks = u32::try_from(total).unwrap_or(u32::MAX);
            self.cache.put_playlist(&playlist).await;
            self.announce(Change::Library);
        }
    }

    // -- the catalogue -----------------------------------------------------------------------

    /// The tracks `ids` name, in that order: from the cache, then from the session, then from the
    /// Web API. What is read is kept. A track no source knows is left out.
    pub async fn tracks(&self, ids: &[TrackId]) -> Vec<Track> {
        let mut known = self.cache.known_tracks(ids).await;
        let mut seen = HashSet::new();
        let mut missing: Vec<TrackId> = Vec::new();
        for id in ids {
            if !known.contains_key(id) && seen.insert(id.clone()) {
                missing.push(id.clone());
            }
        }

        if !missing.is_empty() {
            let found = match meta::tracks(&self.session.get(), &missing).await {
                Ok(found) => found,
                Err(error) => {
                    tracing::info!(%error, "the session cannot describe the tracks");
                    HashMap::new()
                }
            };
            let fresh: Vec<Track> = found.into_values().collect();
            self.cache.put_known_tracks(&fresh).await;
            known.extend(fresh.into_iter().map(|it| (it.id.clone(), it)));

            let mut still: Vec<TrackId> = Vec::new();
            for id in missing {
                if !known.contains_key(&id) {
                    still.push(id);
                }
            }
            if !still.is_empty() {
                match self.api.tracks(&still).await {
                    Ok((found, _)) => {
                        self.cache.put_known_tracks(&found).await;
                        known.extend(found.into_iter().map(|it| (it.id.clone(), it)));
                    }
                    Err(error) => tracing::warn!(%error, "cannot read the tracks"),
                }
            }
        }

        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(track) = known.get(id) {
                out.push(track.clone());
            }
        }
        out
    }

    /// One album and its tracks. Albums do not change, so one reading serves for good.
    pub async fn album(self: &Arc<Self>, id: &AlbumId) -> Result<(Album, Vec<Track>), String> {
        let this = self.clone();
        let id = id.clone();
        self.start(async move { this.read_album(&id).await }).await
    }

    async fn read_album(&self, id: &AlbumId) -> Result<(Album, Vec<Track>), String> {
        if let Some(found) = self.cache.album(id).await {
            return Ok(found);
        }
        self.ready().await;
        let read = match meta::albums(&self.session.get(), std::slice::from_ref(id)).await {
            Ok(mut found) => found.remove(id),
            Err(error) => {
                tracing::info!(%error, "the session cannot describe the album");
                None
            }
        };
        let (album, tracks) = match read {
            Some(read) => {
                let tracks = self.tracks(&read.tracks).await;
                (read.album, tracks)
            }
            None => self.api.album(id).await.map_err(|it| it.to_string())?,
        };
        self.cache.put_album(&album, &tracks).await;
        Ok((album, tracks))
    }

    /// One artist, their releases and their most played tracks, read again once a day.
    pub async fn artist(
        self: &Arc<Self>,
        id: &ArtistId,
        why: Why,
    ) -> Result<(Artist, Vec<Album>, Vec<Track>), String> {
        let this = self.clone();
        let id = id.clone();
        self.start(async move { this.read_artist(&id, why).await })
            .await
    }

    async fn read_artist(
        &self,
        id: &ArtistId,
        why: Why,
    ) -> Result<(Artist, Vec<Album>, Vec<Track>), String> {
        let key = ListKey::Artist(id.0.clone()).as_str();
        if why == Why::Open
            && self.cache.list_state(&key).await.fetched_within(ARTIST_AGE)
            && let Some(found) = self.cache.artist(id).await
        {
            return Ok(found);
        }

        self.ready().await;
        let session = self.session.get();
        let read = match meta::artists(&session, std::slice::from_ref(id)).await {
            Ok(mut found) => found.remove(id),
            Err(error) => {
                tracing::info!(%error, "the session cannot describe the artist");
                None
            }
        };
        let Some(read) = read else {
            return self.web_artist(id).await;
        };

        let albums = match meta::albums(&session, &read.releases).await {
            Ok(found) => found,
            Err(error) => {
                tracing::info!(%error, "the session cannot describe the releases");
                HashMap::new()
            }
        };
        let releases: Vec<Album> = read
            .releases
            .iter()
            .filter_map(|it| albums.get(it).map(|meta| meta.album.clone()))
            .collect();
        self.cache.put_albums(&releases).await;
        let release_ids: Vec<AlbumId> = releases.iter().map(|it| it.id.clone()).collect();
        let top = self.tracks(&read.top).await;
        self.cache
            .put_artist(&read.artist, &release_ids, &top)
            .await;
        Ok((read.artist, releases, top))
    }

    /// An artist from the Web API, for when the session cannot say: no top tracks, which the
    /// Web API closes to this application, and the first few pages of releases.
    async fn web_artist(&self, id: &ArtistId) -> Result<(Artist, Vec<Album>, Vec<Track>), String> {
        let artist = self.api.artist(id).await.map_err(|it| it.to_string())?;
        let mut releases = Vec::new();
        let mut offset = 0;
        while releases.len() < 40 {
            match self.api.artist_albums(id, offset).await {
                Ok(page) => {
                    let more = page.has_more();
                    offset = page.next_offset();
                    releases.extend(page.items);
                    if !more {
                        break;
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "cannot read the releases");
                    break;
                }
            }
        }
        Ok((artist, releases, Vec::new()))
    }

    /// The station built around `seed`, with `seed` first, read again every few hours.
    pub async fn radio(self: &Arc<Self>, seed: &TrackId, why: Why) -> Result<Vec<Track>, String> {
        let this = self.clone();
        let seed = seed.clone();
        self.start(async move { this.read_radio(&seed, why).await })
            .await
    }

    async fn read_radio(&self, seed: &TrackId, why: Why) -> Result<Vec<Track>, String> {
        let list = ListKey::Radio(seed.0.clone());
        let key = list.as_str();
        if why == Why::Open && self.cache.list_state(&key).await.fetched_within(RADIO_AGE) {
            let cached = self.cache.tracks(&list).await;
            if !cached.is_empty() {
                return Ok(cached);
            }
        }
        self.ready().await;
        let mut ids = vec![seed.clone()];
        ids.extend(
            self.radio
                .station_ids(seed)
                .await
                .map_err(|it| it.to_string())?,
        );
        let tracks = self.tracks(&ids).await;
        if self.cache.put_tracks(&list, &tracks).await {
            self.cache.mark_fetched(&key, "").await;
        }
        Ok(tracks)
    }
}

impl Library {
    // -- lyrics ------------------------------------------------------------------------------

    /// The lyrics of `id`, or `None` when Spotify has none. Read from Spotify once, then from the
    /// cache.
    pub async fn lyrics(self: &Arc<Self>, id: &TrackId) -> Result<Option<Lyrics>, String> {
        if let Some((kept, at)) = self.cache.lyrics(id).await {
            let fresh = now().saturating_sub(at)
                < i64::try_from(NO_LYRICS_AGE.as_secs()).unwrap_or(i64::MAX);
            if kept.is_some() || fresh {
                return Ok(kept);
            }
        }
        let this = self.clone();
        let track = id.clone();
        self.once(format!("lyrics:{}", id.0), async move {
            this.ready().await;
            let lyrics = crate::api::lyrics::read(&this.session, &track)
                .await
                .map_err(|it| it.to_string())?;
            this.cache.put_lyrics(&track, lyrics.as_ref()).await;
            Ok(())
        })
        .await?;
        Ok(self.cache.lyrics(id).await.and_then(|(kept, _)| kept))
    }
}

/// Seconds since the epoch.
fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|it| i64::try_from(it.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or_default()
}
