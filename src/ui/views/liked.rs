//! The saved tracks.
//!
//! Spotify builds this list and reaches it through its own endpoints, so it has no identifier and
//! no cover. The library mirrors it and asks only what changed since the last reading.

use zgui::prelude::*;
use zgui::{component, view};

use crate::player::PlayContext;
use crate::ui::format;
use crate::ui::state::ui;
use crate::ui::track::TracklistProps;
use crate::ui::views::ListStatusProps;
use crate::ui::views::header::HeaderProps;

/// The saved tracks.
#[component]
pub fn Liked() -> impl IntoView {
    let app = ui();
    let library = app.services.library.clone();
    let list = crate::ui::list::follow(crate::cache::ListKey::Liked, move |why| {
        let library = library.clone();
        async move { library.sync_liked(why).await }
    });
    let tracks = list.tracks;

    let summary = Signal::derive_local(move || {
        let tracks = tracks.get();
        let length = tracks.iter().map(|track| track.duration).sum();
        format::summary(tracks.len() as u32, length)
    });

    view! {
        column(class = "view") {
            Header(
                kind = "Playlist",
                title = "Liked Songs",
                summary = summary,
                images = Signal::stored_local(Vec::new()),
                tracks = tracks,
                context = Signal::stored_local(PlayContext::Liked),
                hearted = true
            )
            ListStatus(
                empty = Signal::derive_local(move || tracks.with(|it| it.is_empty())),
                loading = list.loading,
                error = list.error,
                retry = UnsyncCallback::new(move |()| list.retry()),
                empty_title = "No liked songs yet",
                empty_text = "Songs you save with the heart show up here."
            )
            box(class = "view__list") {
                Tracklist(
                    tracks = tracks,
                    context = Signal::stored_local(PlayContext::Liked)
                )
            }
        }
    }
}
