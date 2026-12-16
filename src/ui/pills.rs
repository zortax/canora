//! A row of choices with a pill that slides to the one chosen.
//!
//! Every choice is as wide as the others, so where the pill sits is a multiple of that width and
//! nothing has to be measured. The sheet moves it with a transition.

use zgui::prelude::*;
use zgui::reactive::{LocalStorage, RwSignal};
use zgui::{component, view};

use crate::ui::Erase;

/// How wide one choice is, in CSS pixels. The sheet's `.pills__tab` and `.pills__thumb` match.
pub const PILL_WIDTH: f32 = 76.0;

/// A row of choices, one of them chosen.
#[component]
pub fn Pills(
    /// The key of the chosen one.
    value: RwSignal<String, LocalStorage>,
    /// Each choice: its key, and what it says.
    items: Vec<(&'static str, &'static str)>,
) -> impl IntoView {
    let keys: Vec<&'static str> = items.iter().map(|(key, _)| *key).collect();
    let at = Signal::derive_local(move || {
        let chosen = value.get();
        keys.iter().position(|key| *key == chosen).unwrap_or(0)
    });

    let tabs = items
        .into_iter()
        .map(|(key, name)| {
            let on = Signal::derive_local(move || value.get() == key);
            view! {
                control(
                    class = "pills__tab",
                    class:pills__tab-on = on,
                    tabindex = Focus::Sequential,
                    on:click = move |_| value.set(key.to_owned())
                ) {
                    text {{name}}
                }
            }
            .any()
        })
        .collect::<Vec<_>>();

    view! {
        row(class = "pills") {
            box(
                class = "pills__thumb",
                style:transform = move || {
                    Some(format!("translateX({}px)", at.get() as f32 * PILL_WIDTH))
                }
            ) {}
            {tabs}
        }
    }
}
