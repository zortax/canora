//! The heart that saves a track.
//!
//! One control for every place a track can be saved from: the rows of a list and the bar. It is a
//! ghost button, so being saved is never a filled background. A saved track shows a filled heart
//! in the primary colour, and an unsaved one an open heart in the muted tone. A press flips it.

use zgui::prelude::*;
use zgui::reactive::LocalStorage;
use zgui::{component, view};
use zgui_ui::prelude::*;

use crate::models::TrackId;
use crate::ui::Erase;
use crate::ui::icons::{IconProps, IconSize, art};
use crate::ui::state::ui;

/// A heart that saves or unsaves `id`.
///
/// Draws nothing while there is no track, so the bar can hold one whatever it plays.
#[component]
pub fn LikeButton(
    /// Which track. `None` draws nothing.
    #[prop(into)]
    id: Signal<Option<TrackId>, LocalStorage>,
    /// Classes for where it sits.
    #[prop(into, optional)]
    class: Option<String>,
) -> impl IntoView {
    let app = ui();
    let state = app.state;

    let liked = Signal::derive_local(move || {
        id.with(|id| id.as_ref().is_some_and(|id| state.is_liked(id)))
    });
    let shown = Signal::derive_local(move || id.with(Option::is_some));

    let class = format!("like {}", class.unwrap_or_default());
    view! {
        {move || {
            if !shown.get() {
                return ().any();
            }
            let app = app.clone();
            view! {
                Button(
                    variant = ButtonVariant::Ghost,
                    size = ButtonSize::IconXs,
                    class = class.clone(),
                    class:like-on = move || liked.get(),
                    // The row under the heart plays on a click. This one is the heart's alone.
                    on:click:stop = move |_| {
                        if let Some(id) = id.get_untracked() {
                            let on = !app.state.is_liked_untracked(&id);
                            app.state.set_liked(&app.services, id, on);
                        }
                    }
                ) {
                    {move || {
                        let (svg, label) = if liked.get() {
                            (art::HEART, "Remove from your library")
                        } else {
                            (art::HEART_LINE, "Save to your library")
                        };
                        view! { Icon(svg = svg, size = IconSize::Xs, label = label) }.any()
                    }}
                }
            }
            .any()
        }}
    }
}
