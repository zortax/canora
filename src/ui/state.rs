//! What the interface holds while it runs.
//!
//! The playlists, which tracks are saved, and the search text. Everything here is a signal, and
//! everything is written on the interface thread.
//!
//! A like is written to Spotify and to the set below at the same time. The set changes first, so
//! the heart fills under the pointer; a refusal puts it back.

use std::collections::HashSet;
use std::rc::Rc;

use zgui::prelude::*;
use zgui::reactive::{KeyedFields, LocalStorage, RwSignal};

use crate::models::{Playlist, Track, TrackId};
use crate::services::Services;
use crate::ui::router::Router;

/// Whether the account is within reach.
///
/// The window opens on the cached library, so it is drawn before this says `Live`. A failure keeps
/// the library on the screen and puts a mark in the header.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Link {
    /// Connecting, behind whatever the window is already showing.
    #[default]
    Connecting,
    /// Connected.
    Live,
    /// Out of reach, with the reason.
    Broken(String),
}

/// What stopped the connection, in a few words.
///
/// The header has room for a line rather than a paragraph. The log keeps the whole thing.
fn plainly(error: &crate::services::StartError) -> String {
    match error {
        crate::services::StartError::Auth(_) => "Cannot sign in".to_owned(),
        crate::services::StartError::Api(_) => "Spotify is not answering".to_owned(),
        other => other.to_string(),
    }
}

/// What the interface holds.
#[derive(Clone, Copy)]
pub struct AppState {
    /// Every playlist, in the order Spotify lists them.
    pub playlists: RwSignal<Vec<Playlist>, LocalStorage>,
    /// How many tracks are saved.
    pub liked_total: RwSignal<u32, LocalStorage>,
    /// Which tracks are saved: all of them, mirrored from the cache.
    ///
    /// Keyed, so a row reads its own track and a like wakes the rows that show that track rather
    /// than every row on the screen.
    pub liked: KeyedFields<TrackId, ()>,
    /// The same set, for replacing it whole. Nothing subscribes to it.
    liked_ids: RwSignal<HashSet<TrackId>, LocalStorage>,
    /// How many times each list changed underneath the interface, by its key.
    ///
    /// A view showing a list reads its count here, and reads the cache again when it moves.
    pub epochs: KeyedFields<String, u64>,
    /// How many times the person pressed sync. An open view reads its list again on each.
    pub sync_epoch: RwSignal<u64, LocalStorage>,
    /// What is in the search field.
    pub query: RwSignal<String, LocalStorage>,
    /// Which tab of the results is open. It stays while the words change.
    pub search_tab: RwSignal<String, LocalStorage>,
    /// Whether a search is out, for the mark beside the tabs wherever they stand.
    pub search_busy: RwSignal<bool, LocalStorage>,
    /// Whether the dialog that makes a playlist is open, and the track to put in it once made,
    /// when a track's menu opened it.
    pub new_playlist: RwSignal<Option<Option<TrackId>>, LocalStorage>,
    /// Which step the moving wave mark stands at.
    pub wave: RwSignal<usize, LocalStorage>,
    /// How many moving wave marks are on screen. The clock runs only while there is one.
    pub waving: RwSignal<usize, LocalStorage>,
    /// The playlist the rename dialog is open for, if it is.
    pub renaming: RwSignal<Option<crate::models::PlaylistId>, LocalStorage>,
    /// The playlist the delete dialog is open for, if it is.
    pub deleting: RwSignal<Option<crate::models::PlaylistId>, LocalStorage>,
    /// Whether the library is being read again.
    pub syncing: RwSignal<bool, LocalStorage>,
    /// Whether the account is within reach.
    pub link: RwSignal<Link, LocalStorage>,
    /// Whether a connection attempt is running. One at a time.
    pub linking: RwSignal<bool, LocalStorage>,
    /// What the account is called.
    ///
    /// Seeded from the cache, so the header has a name before the account is read again.
    pub who: RwSignal<String, LocalStorage>,
    /// How the account arranges its playlists, and which folders are open.
    pub layout: RwSignal<Vec<crate::api::direct::Entry>, LocalStorage>,
    /// Which folders the sidebar shows the inside of.
    pub open_folders: RwSignal<HashSet<String>, LocalStorage>,
    /// The tracks the view is showing.
    ///
    /// One view is on the screen at a time, and it fills this. An edit takes a row out here, so
    /// the list answers at once rather than waiting for Spotify to agree with itself.
    pub tracks: RwSignal<std::rc::Rc<Vec<Track>>, LocalStorage>,
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

impl AppState {
    /// A state with nothing loaded.
    #[must_use]
    pub fn new() -> Self {
        Self {
            playlists: RwSignal::new_local(Vec::new()),
            liked_total: RwSignal::new_local(0),
            liked: KeyedFields::new(),
            liked_ids: RwSignal::new_local(HashSet::new()),
            epochs: KeyedFields::new(),
            sync_epoch: RwSignal::new_local(0),
            query: RwSignal::new_local(String::new()),
            search_tab: RwSignal::new_local("all".to_owned()),
            search_busy: RwSignal::new_local(false),
            new_playlist: RwSignal::new_local(None),
            wave: RwSignal::new_local(0),
            waving: RwSignal::new_local(0),
            renaming: RwSignal::new_local(None),
            deleting: RwSignal::new_local(None),
            syncing: RwSignal::new_local(false),
            link: RwSignal::new_local(Link::default()),
            linking: RwSignal::new_local(false),
            who: RwSignal::new_local(String::new()),
            layout: RwSignal::new_local(Vec::new()),
            open_folders: RwSignal::new_local(HashSet::new()),
            tracks: RwSignal::new_local(std::rc::Rc::new(Vec::new())),
        }
    }

    /// Connects the session and reads the account, behind whatever the window is showing.
    ///
    /// This is both the first attempt and the retry the header offers. A failure leaves the cached
    /// library on the screen and puts a mark in the header.
    pub fn link_up(&self, services: &Services) {
        if self.linking.get_untracked() {
            return;
        }
        self.linking.set(true);
        self.link.set(Link::Connecting);

        let state = *self;
        let services = services.clone();
        zgui::reactive::spawn_detached(async move {
            let result = services
                .link(|phase| tracing::info!(?phase, "login phase"))
                .await;
            state.linking.set(false);
            match result {
                Ok(me) => {
                    state.who.set(me.display_name);
                    state.link.set(Link::Live);
                }
                Err(error) => {
                    tracing::warn!(%error, "cannot reach the account");
                    state.link.set(Link::Broken(plainly(&error)));
                }
            }
        });
    }

    /// Asks Spotify about the library, the saved tracks and the open list, whatever their
    /// versions say and however recently they were asked about.
    pub fn sync(&self, services: &Services) {
        if self.syncing.get_untracked() {
            return;
        }
        self.syncing.set(true);
        self.sync_epoch.update(|it| *it += 1);

        let state = *self;
        let library = services.library.clone();
        zgui::reactive::spawn_detached(async move {
            use crate::library::Why;
            let (library_read, liked_read) = futures_util::future::join(
                library.sync_library(Why::Manual),
                library.sync_liked(Why::Manual),
            )
            .await;
            for error in [library_read.err(), liked_read.err()].into_iter().flatten() {
                tracing::warn!(%error, "cannot read the library again");
            }
            state.syncing.set(false);
        });
    }

    /// The playlist the sidebar already holds, when it holds it.
    ///
    /// The sidebar reads every playlist at the start, so opening one needs no request of its own.
    #[must_use]
    pub fn known_playlist(&self, id: &crate::models::PlaylistId) -> Option<Playlist> {
        self.playlists.with_untracked(|playlists| {
            playlists
                .iter()
                .find(|it| it.id.as_ref() == Some(id))
                .cloned()
        })
    }

    /// Whether `id` is saved.
    #[must_use]
    pub fn is_liked(&self, id: &TrackId) -> bool {
        self.liked.with_value(id, |()| ()).is_some()
    }

    /// Whether `id` is saved, subscribing nothing. For a handler deciding what a press means.
    #[must_use]
    pub fn is_liked_untracked(&self, id: &TrackId) -> bool {
        self.liked.contains_key(id)
    }

    /// Records whether `id` is saved, here only. Spotify is not told.
    fn put_liked(&self, id: &TrackId, on: bool) {
        if on {
            if !self.liked.contains_key(id) {
                self.liked.insert(id.clone(), ());
            }
            self.liked_ids.update_untracked(|ids| {
                ids.insert(id.clone());
            });
        } else {
            self.liked.remove(id);
            self.liked_ids.update_untracked(|ids| {
                ids.remove(id);
            });
        }
    }

    /// Draws what the cache holds: the account's name, the playlists and the saved tracks.
    ///
    /// Reads only the local copy, so it finishes in milliseconds and works with no network at all.
    pub fn show_cached(&self, services: &Services) {
        let state = *self;
        let services = services.clone();
        spawn_local(async move {
            if let Some(me) = services.cache.profile().await {
                state.who.set(me.display_name);
            }
            state.reload_library(&services).await;
            state.reload_liked(&services).await;
        });
    }

    /// Reads the playlists and their arrangement from the cache.
    pub async fn reload_library(&self, services: &Services) {
        // Both are read before either is written, and the arrangement is written first. The
        // sidebar reads the two together: with playlists and no arrangement it draws a flat
        // list, so writing them the other way round shows the whole library unfoldered for a
        // frame and then folds it.
        let cached = services.cache.playlists().await;
        let layout = services.cache.layout().await;
        if cached != self.playlists.get_untracked() || layout != self.layout.get_untracked() {
            self.layout.set(layout);
            self.playlists.set(cached);
        }
    }

    /// Reads which tracks are saved from the cache, and moves only the hearts that changed.
    pub async fn reload_liked(&self, services: &Services) {
        let saved: HashSet<TrackId> = services.cache.saved().await.into_iter().collect();
        self.liked_total
            .set(u32::try_from(saved.len()).unwrap_or(u32::MAX));
        let old = self.liked_ids.get_untracked();
        for gone in old.difference(&saved) {
            self.liked.remove(gone);
        }
        for new in saved.difference(&old) {
            self.liked.insert(new.clone(), ());
        }
        self.liked_ids.set(saved);
    }

    /// Asks Spotify whether the library or the saved tracks changed, behind whatever the window
    /// is showing.
    ///
    /// Called when the session comes up and when the window regains focus. Each reading waits a
    /// while before it asks again, so calling this often costs nothing.
    pub fn refresh(&self, services: &Services) {
        let library = services.library.clone();
        zgui::reactive::spawn_detached(async move {
            use crate::library::Why;
            let (library_read, liked_read) = futures_util::future::join(
                library.sync_library(Why::Open),
                library.sync_liked(Why::Open),
            )
            .await;
            for error in [library_read.err(), liked_read.err()].into_iter().flatten() {
                tracing::warn!(%error, "cannot read the library");
            }
        });
    }

    /// Follows what the library announces, for as long as the interface runs.
    pub fn follow(&self, services: &Services) {
        use crate::library::Change;

        let state = *self;
        let services = services.clone();
        let mut changes = services.library.subscribe();
        spawn_local(async move {
            loop {
                match changes.recv().await {
                    Ok(Change::Library) => state.reload_library(&services).await,
                    Ok(Change::Liked) => state.reload_liked(&services).await,
                    Ok(Change::List(key)) => state.bump(key),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        // Too much at once. Read everything again.
                        state.reload_library(&services).await;
                        state.reload_liked(&services).await;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                }
            }
        });
    }

    /// Records that the list under `key` changed.
    pub fn bump(&self, key: String) {
        let next = self.epochs.with_untracked(&key, |it| it + 1).unwrap_or(1);
        self.epochs.insert(key, next);
    }

    /// How many times the list under `key` changed, subscribing to it.
    #[must_use]
    pub fn epoch(&self, key: &str) -> u64 {
        self.epochs
            .with_value(&key.to_owned(), |it| *it)
            .unwrap_or_default()
    }

    /// The sidebar's rows: the playlists, in folders where the account puts them.
    ///
    /// A playlist the arrangement does not mention still shows, at the end. The two lists come
    /// from different places and one can be newer than the other.
    #[must_use]
    pub fn library(&self) -> Vec<crate::models::LibraryNode> {
        use crate::api::direct::Entry;
        use crate::models::LibraryNode;

        let playlists = self.playlists.get();
        let layout = self.layout.get();
        if layout.is_empty() {
            return playlists.into_iter().map(LibraryNode::Playlist).collect();
        }

        let by_id: std::collections::HashMap<_, _> = playlists
            .iter()
            .filter_map(|playlist| Some((playlist.id.clone()?, playlist.clone())))
            .collect();
        let mut placed = HashSet::new();
        let mut nodes = Vec::new();

        for entry in &layout {
            match entry {
                Entry::Playlist(id) => {
                    if let Some(playlist) = by_id.get(id) {
                        placed.insert(id.clone());
                        nodes.push(LibraryNode::Playlist(playlist.clone()));
                    }
                }
                Entry::Folder {
                    id,
                    name,
                    playlists: inside,
                } => {
                    let held: Vec<_> = inside
                        .iter()
                        .filter_map(|id| {
                            let playlist = by_id.get(id)?;
                            placed.insert(id.clone());
                            Some(playlist.clone())
                        })
                        .collect();
                    if !held.is_empty() {
                        nodes.push(LibraryNode::Folder {
                            id: id.clone(),
                            name: name.clone(),
                            playlists: held,
                        });
                    }
                }
            }
        }

        // Anything the arrangement has not caught up with.
        for playlist in playlists {
            if playlist.id.as_ref().is_some_and(|id| !placed.contains(id)) {
                nodes.push(LibraryNode::Playlist(playlist));
            }
        }
        nodes
    }

    /// Opens or closes a folder.
    pub fn toggle_folder(&self, id: &str) {
        self.open_folders.update(|open| {
            if !open.remove(id) {
                open.insert(id.to_owned());
            }
        });
    }

    /// Saves or unsaves a track.
    ///
    /// Change the set first, so the heart answers the click. Put it back if Spotify refuses.
    pub fn set_liked(&self, services: &Services, id: TrackId, on: bool) {
        let state = *self;
        self.put_liked(&id, on);
        self.liked_total.update(|total| {
            if on {
                *total += 1;
            } else {
                *total = total.saturating_sub(1);
            }
        });

        let library = services.library.clone();
        zgui::reactive::spawn_detached(async move {
            if let Err(error) = library.set_saved(&id, on).await {
                tracing::warn!(%error, %id, "cannot change the saved tracks");
                crate::ui::notify::failed(
                    if on {
                        "Could not save the song"
                    } else {
                        "Could not remove the song"
                    },
                    &error,
                );
                // Spotify said no. Show what Spotify holds.
                state.put_liked(&id, !on);
                state.liked_total.update(|total| {
                    if on {
                        *total = total.saturating_sub(1);
                    } else {
                        *total += 1;
                    }
                });
            }
        });
    }
}

/// Everything a component reaches through context.
#[derive(Clone)]
pub struct Ui {
    /// What the interface talks to.
    pub services: Services,
    /// What it holds.
    pub state: AppState,
    /// Where it is.
    pub router: Router,
    /// What the player is doing.
    pub playback: crate::player::state::PlaybackStore,
    /// Which track is loaded, for the rows that ask whether it is theirs.
    pub current: zgui::reactive::Selector<Option<TrackId>>,
}

/// The context a component reads.
///
/// Every view needs this. The root provides it before it draws anything, so a component that
/// cannot find it is a fault in this application rather than a state to handle.
#[must_use]
pub fn ui() -> Rc<Ui> {
    use_local_context::<Rc<Ui>>().expect("the interface context is provided at the root")
}
