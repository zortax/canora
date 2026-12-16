//! What plays next.
//!
//! The list opens over the bar rather than beside it, so the window keeps its shape. Rows here
//! carry no covers: the list can be long, and every picture costs a rasteriser pass. A press on
//! a row plays it; the cross that shows under the pointer takes it out.

use zgui::prelude::*;
use zgui::vocab::HasPopup;
use zgui::{component, view};
use zgui_ui::OverlayState;
use zgui_ui::prelude::*;

use crate::ui::Erase;
use crate::ui::format;
use crate::ui::icons::{IconProps, IconSize, art};
use crate::ui::state::ui;

/// The button that opens the queue.
#[component]
pub fn QueueButton() -> impl IntoView {
    view! {
        Popover {
            QueueTrigger()
            PopoverContent(class = "queue") {
                QueuePanel()
            }
        }
    }
}

/// What opens the queue.
///
/// It opens on the press rather than on the release, which is what a menu does and what a pointer
/// expects of one. The library's own trigger opens on the click, and a press that opened it first
/// would meet that click on the way up and close it again — so this is the same trigger with the
/// one line moved.
#[component]
fn QueueTrigger() -> impl IntoView {
    let state = OverlayState::current();
    let own = state.map_or_else(Attrs::new, |state| state.trigger_attrs(HasPopup::Dialog));
    let node = state.map_or_else(NodeRef::new, |state| state.trigger());

    view! {
        Button(
            node_ref = node,
            variant = ButtonVariant::Ghost,
            size = ButtonSize::IconSm,
            on:pointer_down = move |_| {
                if let Some(state) = state {
                    state.toggle();
                }
            },
            {..own}
        ) {
            Icon(svg = art::QUEUE, size = IconSize::Sm, label = "Queue")
        }
    }
}

/// What plays next.
#[component]
fn QueuePanel() -> impl IntoView {
    let app = ui();
    let playback = app.playback;
    let state = app.state;
    let player = app.services.player.clone();

    // Where the queue came from, as a reader knows it.
    let source = Signal::derive_local(move || {
        let context = playback
            .playing
            .with(|it| it.as_ref().map(|it| it.context.clone()))?;
        let name = match context {
            crate::player::PlayContext::Liked => "Liked Songs".to_owned(),
            crate::player::PlayContext::Playlist(id) => state.known_playlist(&id)?.name,
            crate::player::PlayContext::Album(_) => "an album".to_owned(),
            crate::player::PlayContext::Radio { .. } => "a song radio".to_owned(),
            crate::player::PlayContext::Adhoc => return None,
        };
        Some(format!(
            "Playing from {}",
            format::truncate(&name, format::QUEUE)
        ))
    });

    let now = Signal::derive_local(move || {
        playback.playing.with(|playing| {
            playing.as_ref().map(|it| {
                (
                    format::truncate(&it.track.name, format::QUEUE).into_owned(),
                    format::truncate(&it.track.artist_line(), format::QUEUE).into_owned(),
                )
            })
        })
    });

    view! {
        column(class = "queue__body") {
            {move || {
                now.get()
                    .map(|(title, artist)| {
                        view! {
                            column(class = "queue__group") {
                                text(class = "queue__label") {
                                    {move || source.get().unwrap_or_else(|| "Now playing".to_owned())}
                                }
                                column(class = "queue__row queue__row-on") {
                                    text(class = "queue__title") {{title}}
                                    text(class = "queue__artist") {{artist}}
                                }
                            }
                        }
                        .any()
                    })
                    .unwrap_or_else(|| ().any())
            }}

            column(class = "queue__group") {
                text(class = "queue__label") {"Next"}
                scroll(class = "queue__list") {
                    {move || {
                        let upcoming = playback.upcoming.get();
                        if upcoming.is_empty() {
                            return view! {
                                text(class = "queue__empty") {"Nothing is queued."}
                            }
                            .any();
                        }
                        upcoming
                            .iter()
                            .take(50)
                            .enumerate()
                            .map(|(index, track)| {
                                let title =
                                    format::truncate(&track.name, format::QUEUE).into_owned();
                                let artist = format::truncate(
                                    &track.artist_line(),
                                    format::QUEUE,
                                )
                                .into_owned();
                                let (jump, drop) = (player.clone(), player.clone());
                                view! {
                                    control(
                                        class = "queue__row queue__row-next",
                                        tabindex = Focus::Sequential,
                                        on:click = move |_| jump.jump_to(index)
                                    ) {
                                        column(class = "queue__text") {
                                            text(class = "queue__title") {{title}}
                                            text(class = "queue__artist") {{artist}}
                                        }
                                        Button(
                                            class = "queue__drop",
                                            variant = ButtonVariant::Ghost,
                                            size = ButtonSize::IconXs,
                                            on:click:stop = move |_| drop.remove(index)
                                        ) {
                                            Icon(
                                                svg = art::WINDOW_CLOSE,
                                                size = IconSize::Xs,
                                                label = "Remove from queue"
                                            )
                                        }
                                    }
                                }
                                .any()
                            })
                            .collect::<Vec<_>>()
                            .any()
                    }}
                }
            }
        }
    }
}
