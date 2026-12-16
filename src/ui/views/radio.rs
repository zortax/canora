//! A station built around one track.
//!
//! The station reads like a playlist and plays like one. The track it was built around leads it:
//! asking for a song's radio and hearing a different song first reads as the wrong station.

use std::rc::Rc;

use zgui::prelude::*;
use zgui::reactive::{RenderEffect, RwSignal};
use zgui::{component, view};

use crate::models::{Track, TrackId};
use crate::player::PlayContext;
use crate::ui::format;
use crate::ui::state::ui;
use crate::ui::track::TracklistProps;
use crate::ui::views::ListStatusProps;
use crate::ui::views::header::HeaderProps;

/// A station built around one track.
#[component]
pub fn RadioView(
    /// The track it is built around.
    seed: TrackId,
) -> impl IntoView {
    let app = ui();
    let tracks = app.state.tracks;
    tracks.set(Rc::new(Vec::new()));
    let loading = RwSignal::new_local(true);
    let error = RwSignal::new_local(None::<String>);
    // Bumped by "Try again".
    let attempt = RwSignal::new_local(0_u64);
    let about = RwSignal::new_local(Option::<Track>::None);

    let reading = RenderEffect::new({
        let app = app.clone();
        let seed = seed.clone();
        move |_| {
            let _ = attempt.get();
            let app = app.clone();
            let seed = seed.clone();
            spawn_local(async move {
                match app
                    .services
                    .library
                    .radio(&seed, crate::library::Why::Open)
                    .await
                {
                    Ok(found) => {
                        about.set(found.first().cloned());
                        tracks.set(Rc::new(found));
                        error.set(None);
                    }
                    Err(why) => {
                        tracing::warn!(error = %why, %seed, "cannot build the station");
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

    let context = Signal::stored_local(PlayContext::Radio { seed });

    // The station is named after the track it leads with.
    let title = Signal::derive_local(move || {
        about.with(|track| {
            track
                .as_ref()
                .map(|track| format!("{} Radio", track.name))
                .unwrap_or_else(|| "Radio".to_owned())
        })
    });

    let kind = Signal::derive_local(move || {
        about.with(|track| {
            track
                .as_ref()
                .map(|track| format!("Station · {}", track.artist_line()))
                .unwrap_or_else(|| "Station".to_owned())
        })
    });

    let images = Signal::derive_local(move || {
        about.with(|track| {
            track
                .as_ref()
                .and_then(|track| track.album.as_ref())
                .map(|album| album.images.clone())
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
                empty_title = "No station for this song",
                empty_text = "Spotify had nothing to build one from."
            )
            box(class = "view__list") {
                Tracklist(tracks = tracks, context = context)
            }
        }
    }
}
