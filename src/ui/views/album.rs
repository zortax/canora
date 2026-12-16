//! One album.

use std::rc::Rc;

use zgui::prelude::*;
use zgui::reactive::{RenderEffect, RwSignal};
use zgui::{component, view};

use crate::models::{Album, AlbumId};
use crate::player::PlayContext;
use crate::ui::format;
use crate::ui::state::ui;
use crate::ui::track::TracklistProps;
use crate::ui::views::ListStatusProps;
use crate::ui::views::header::HeaderProps;

/// One album.
#[component]
pub fn AlbumView(
    /// Which album.
    id: AlbumId,
) -> impl IntoView {
    let app = ui();
    let album = RwSignal::new_local(Option::<Album>::None);
    let tracks = app.state.tracks;
    tracks.set(Rc::new(Vec::new()));
    let loading = RwSignal::new_local(true);
    let error = RwSignal::new_local(None::<String>);
    // Bumped by "Try again".
    let attempt = RwSignal::new_local(0_u64);

    let reading = RenderEffect::new({
        let app = app.clone();
        let id = id.clone();
        move |_| {
            let _ = attempt.get();
            let app = app.clone();
            let id = id.clone();
            spawn_local(async move {
                // Albums do not change: one reading, kept, serves every later visit.
                match app.services.library.album(&id).await {
                    Ok((found, found_tracks)) => {
                        album.set(Some(found));
                        tracks.set(Rc::new(found_tracks));
                        error.set(None);
                    }
                    Err(why) => {
                        tracing::warn!(error = %why, %id, "cannot read the album");
                        error.set(Some(why.to_string()));
                    }
                }
                loading.set(false);
            });
        }
    });
    on_cleanup_local(move || drop(reading));
    let retry = UnsyncCallback::new(move |()| {
        error.set(None);
        loading.set(true);
        attempt.update(|it| *it += 1);
    });

    let context = Signal::stored_local(PlayContext::Album(id));

    let title = Signal::derive_local(move || {
        album.with(|album| album.as_ref().map(|it| it.name.clone()).unwrap_or_default())
    });

    let kind = Signal::derive_local(move || {
        album.with(|album| {
            album
                .as_ref()
                .map(|it| {
                    let artists = it
                        .artists
                        .iter()
                        .map(|artist| artist.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    match it.year {
                        Some(year) => format!("Album · {artists} · {year}"),
                        None => format!("Album · {artists}"),
                    }
                })
                .unwrap_or_default()
        })
    });

    let images = Signal::derive_local(move || {
        album.with(|album| {
            album
                .as_ref()
                .map(|it| it.images.clone())
                .unwrap_or_default()
        })
    });

    let summary = Signal::derive_local(move || {
        let tracks = tracks.get();
        let length = tracks.iter().map(|track| track.duration).sum();
        format::summary(tracks.len() as u32, length)
    });

    view! {
        column(class = "view") {
            Header(
                kind = kind,
                title = title,
                summary = summary,
                images = images,
                tracks = tracks,
                context = context
            )
            ListStatus(
                empty = Signal::derive_local(move || tracks.with(|it| it.is_empty())),
                loading = loading,
                error = error,
                retry = retry,
                empty_title = "Nothing here",
                empty_text = "This album holds no tracks."
            )
            box(class = "view__list") {
                Tracklist(tracks = tracks, context = context, album_numbers = true)
            }
        }
    }
}
