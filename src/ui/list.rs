//! A view's hold on one cached list.
//!
//! A view draws its list from the cache at once, asks the library to bring it up to date, and
//! reads the cache again whenever the library says the list changed. A press on sync asks again,
//! whatever the list's version says.

use std::future::Future;
use std::rc::Rc;

use zgui::prelude::*;
use zgui::reactive::{LocalStorage, RenderEffect, RwSignal};

use crate::cache::ListKey;
use crate::library::Why;
use crate::models::Track;
use crate::ui::state::ui;

/// What a view reads of its list.
#[derive(Clone, Copy)]
pub struct Followed {
    /// The tracks, as the cache holds them.
    pub tracks: RwSignal<Rc<Vec<Track>>, LocalStorage>,
    /// Whether the list is still on its way, with nothing cached to show meanwhile.
    pub loading: RwSignal<bool, LocalStorage>,
    /// Why the last reading failed, when it did.
    pub error: RwSignal<Option<String>, LocalStorage>,
    /// Bumped to ask the library again, as "Try again" does.
    pub attempt: RwSignal<u64, LocalStorage>,
}

impl Followed {
    /// Asks the library for the list once more.
    pub fn retry(&self) {
        self.error.set(None);
        self.loading.set(true);
        self.attempt.update(|it| *it += 1);
    }
}

/// Follows the list under `key` for as long as the calling view lives.
///
/// `ensure` asks the library to bring the list up to date: with [`Why::Open`] when the view opens,
/// and with [`Why::Manual`] on every press of sync after that.
pub fn follow<F, Fut>(key: ListKey, ensure: F) -> Followed
where
    F: Fn(Why) -> Fut + 'static,
    Fut: Future<Output = Result<(), String>> + 'static,
{
    let app = ui();
    let state = app.state;
    // The list the shell's edits reach. It starts empty, so the last view's tracks never show
    // under this view's header.
    let tracks = state.tracks;
    tracks.set(Rc::new(Vec::new()));
    let loading = RwSignal::new_local(true);
    let error = RwSignal::new_local(None::<String>);
    let attempt = RwSignal::new_local(0_u64);

    // Read the cache now, and again on every change the library announces.
    let services = app.services.clone();
    let name = key.as_str();
    let reading = RenderEffect::new(move |_| {
        let _ = state.epoch(&name);
        let services = services.clone();
        let key = key.clone();
        spawn_local(async move {
            let read = services.cache.tracks(&key).await;
            if !read.is_empty() {
                loading.set(false);
            }
            if tracks.with_untracked(|tracks| **tracks != read) {
                tracks.set(Rc::new(read));
            }
        });
    });

    // Ask the library on open, and by hand on each press of sync.
    let asking = RenderEffect::new(move |previous: Option<u64>| {
        let pressed = state.sync_epoch.get();
        let _ = attempt.get();
        let why = if previous.is_none() {
            Why::Open
        } else {
            Why::Manual
        };
        let reply = ensure(why);
        spawn_local(async move {
            let result = reply.await;
            loading.set(false);
            match result {
                Ok(()) => error.set(None),
                Err(reason) => {
                    tracing::warn!(%reason, "cannot read the list");
                    error.set(Some(reason));
                }
            }
        });
        pressed
    });

    on_cleanup_local(move || {
        drop(reading);
        drop(asking);
    });

    Followed {
        tracks,
        loading,
        error,
        attempt,
    }
}
