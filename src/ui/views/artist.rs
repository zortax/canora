//! One artist: what they are best known for, and what they released.
//!
//! Spotify closed the top-tracks endpoint to applications registered after 2024. The list is empty
//! when it refuses, and the albums below carry the page.

use std::rc::Rc;

use zgui::prelude::*;
use zgui::reactive::{RenderEffect, RwSignal};
use zgui::{component, view};
use zgui_ui::prelude::*;

use crate::models::{Album, Artist, ArtistId, Track};
use crate::player::PlayContext;
use crate::ui::Erase;
use crate::ui::art::ArtProps;
use crate::ui::icons::{IconProps, IconSize, art};
use crate::ui::router::Route;
use crate::ui::state::ui;
use crate::ui::track::{ROW_HEIGHT, TracklistProps};
use crate::ui::views::WaitingProps;
use crate::ui::views::header::HeaderProps;

/// One artist.
#[component]
pub fn ArtistView(
    /// Which artist.
    id: ArtistId,
) -> impl IntoView {
    let app = ui();
    let artist = RwSignal::new_local(Option::<Artist>::None);
    let top = RwSignal::new_local(Rc::new(Vec::<Track>::new()));
    let albums = RwSignal::new_local(Rc::new(Vec::<Album>::new()));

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
                // The session states the artist, their most played tracks and every release in
                // one reading, kept for a day.
                match app
                    .services
                    .library
                    .artist(&id, crate::library::Why::Open)
                    .await
                {
                    Ok((found, releases, tracks)) => {
                        artist.set(Some(found));
                        top.set(Rc::new(tracks));
                        albums.set(Rc::new(releases));
                        error.set(None);
                    }
                    Err(why) => {
                        tracing::warn!(error = %why, %id, "cannot read the artist");
                        error.set(Some(why.to_string()));
                    }
                }
            });
        }
    });
    on_cleanup_local(move || drop(reading));
    let arrived = Signal::derive_local(move || artist.with(Option::is_some));

    let title = Signal::derive_local(move || {
        artist.with(|artist| {
            artist
                .as_ref()
                .map(|it| it.name.clone())
                .unwrap_or_default()
        })
    });

    let images = Signal::derive_local(move || {
        artist.with(|artist| {
            artist
                .as_ref()
                .map(|it| it.images.clone())
                .unwrap_or_default()
        })
    });

    // Spotify stopped giving follower counts to applications like this one, so the line under
    // the name counts what it does give.
    let summary = Signal::derive_local(move || {
        let releases = albums.with(|albums| albums.len());
        match releases {
            0 => String::new(),
            1 => "1 release".to_owned(),
            many => format!("{many} releases"),
        }
    });

    let radio: std::rc::Rc<dyn Fn()> = {
        let app = app.clone();
        std::rc::Rc::new(move || {
            // A station needs a track to build on. Take the first one this artist is known for.
            if let Some(seed) = top.with(|tracks| tracks.first().map(|track| track.id.clone())) {
                crate::ui::track::start_radio(&app, seed);
            }
        })
    };

    let has_top = Signal::derive_local(move || top.with(|tracks| !tracks.is_empty()));
    // Five of the most played, or all of them once asked.
    let expanded = RwSignal::new_local(false);
    let shown = Signal::derive_local(move || {
        let all = top.get();
        if expanded.get() || all.len() <= TOP_SHOWN {
            all
        } else {
            Rc::new(all[..TOP_SHOWN].to_vec())
        }
    });
    let more_than_shown = Signal::derive_local(move || top.with(|tracks| tracks.len() > TOP_SHOWN));
    // The list is exactly as tall as its rows, so the releases start right under it.
    #[expect(clippy::cast_precision_loss, reason = "ten rows at most")]
    let top_height = Signal::derive_local(move || {
        Some(format!(
            "{}px",
            shown.with(|it| it.len()) as f32 * ROW_HEIGHT
        ))
    });

    view! {
        column(class = "view") {
            // One scroll for the whole page, header included: a short window reaches the
            // releases by scrolling rather than losing them below the edge.
            scroll(class = "page") {
                Header(
                    kind = "Artist",
                    title = title,
                    summary = summary,
                    images = images,
                    tracks = top,
                    context = Signal::stored_local(PlayContext::Adhoc),
                    round = true
                ) {
                    {move || {
                        let radio = radio.clone();
                        if has_top.get() {
                            view! {
                                Button(
                                    variant = ButtonVariant::Ghost,
                                    size = ButtonSize::IconSm,
                                    on:click = move |_| radio()
                                ) {
                                    Icon(svg = art::RADIO, size = IconSize::Sm, label = "Song radio")
                                }
                            }
                            .any()
                        } else {
                            ().any()
                        }
                    }}
                }

                {move || {
                    if !arrived.get() {
                        // In the same place a list puts its own: under the header, not in the middle.
                        return match error.get() {
                            Some(why) => view! {
                                box(class = "view__wait") {
                                Empty {
                                    EmptyTitle {"This did not load"}
                                    EmptyDescription {{why}}
                                    Button(
                                        variant = ButtonVariant::Outline,
                                        size = ButtonSize::Sm,
                                        on:click = move |_| {
                                            error.set(None);
                                            attempt.update(|it| *it += 1);
                                        }
                                    ) {"Try again"}
                                }
                                }
                            }
                            .any(),
                            None => view! { Waiting() }.any(),
                        };
                    }
                    view! {
                        column(class = "sect") {
                            {move || {
                                if has_top.get() {
                                    view! {
                                        row(class = "sect__head") {
                                            text(class = "sect__label") {"Popular"}
                                            box(class = "hdr__spacer") {}
                                            {move || {
                                                if !more_than_shown.get() {
                                                    return ().any();
                                                }
                                                view! {
                                                    Button(
                                                        variant = ButtonVariant::Ghost,
                                                        size = ButtonSize::Sm,
                                                        on:click = move |_| expanded.update(|it| *it = !*it)
                                                    ) {
                                                        text {{move || {
                                                            if expanded.get() { "Show less" } else { "Show more" }
                                                        }}}
                                                    }
                                                }
                                                .any()
                                            }}
                                        }
                                        box(class = "sect__top", style:height = top_height) {
                                            Tracklist(
                                                tracks = shown,
                                                context = Signal::stored_local(PlayContext::Adhoc)
                                            )
                                        }
                                    }
                                    .any()
                                } else {
                                    ().any()
                                }
                            }}

                            text(class = "sect__label") {"Releases"}
                            AlbumGrid(albums = albums)
                        }
                    }
                    .any()
                }}
            }
        }
    }
}

/// How many of an artist's most played tracks show before "Show more".
const TOP_SHOWN: usize = 5;

/// A grid of covers.
#[component]
pub fn AlbumGrid(
    /// Which albums.
    #[prop(into)]
    albums: Signal<Rc<Vec<Album>>, zgui::reactive::LocalStorage>,
) -> impl IntoView {
    let router = ui().router;

    view! {
        box(class = "grid") {
            {move || {
                albums
                    .get()
                    .iter()
                    .map(|album| {
                        let id = album.id.clone();
                        let name =
                            crate::ui::format::truncate(&album.name, crate::ui::format::CARD).into_owned();
                        let year = album.year.map(|year| year.to_string()).unwrap_or_default();
                        let images = album.images.clone();
                        view! {
                            control(
                                class = "card",
                                tabindex = Focus::Sequential,
                                on:click = move |_| router.go(Route::Album(id.clone()))
                            ) {
                                Art(
                                    images = Signal::stored_local(images),
                                    class = "art art-card",
                                    want = 300
                                )
                                text(class = "card__title") {{name}}
                                text(class = "card__note") {{year}}
                            }
                        }
                        .any()
                    })
                    .collect::<Vec<_>>()
            }}
        }
    }
}
