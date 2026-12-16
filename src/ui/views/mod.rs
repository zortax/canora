//! What the main area shows.

pub mod album;
pub mod artist;
pub mod header;
pub mod liked;
pub mod playlist;
pub mod radio;
pub mod search;
pub mod welcome;

use zgui::prelude::*;
use zgui::reactive::LocalStorage;
use zgui::{component, view};
use zgui_ui::prelude::*;

use crate::ui::Erase;

/// Rows that stand in for a list that has not arrived.
#[component]
pub fn Waiting() -> impl IntoView {
    view! {
        column(class = "wait") {
            {(0..8)
                .map(|_| view! { Skeleton(class = "wait__row") }.any())
                .collect::<Vec<_>>()}
        }
    }
}

/// What a list shows in place of its rows, or nothing once it has rows.
///
/// While the first reading is on its way, rows that stand in for it. When it failed, why, with
/// a way to try again. When it came back empty, `empty_title` and `empty_text`. A reading that
/// fails while rows are already shown leaves them shown.
#[component]
pub fn ListStatus(
    /// Whether the list has no rows.
    #[prop(into)]
    empty: Signal<bool, LocalStorage>,
    /// Whether the first reading is still on its way.
    #[prop(into)]
    loading: Signal<bool, LocalStorage>,
    /// Why the last reading failed, when it did.
    #[prop(into)]
    error: Signal<Option<String>, LocalStorage>,
    /// Reads the list again.
    retry: UnsyncCallback<()>,
    /// What an empty list says, as its heading.
    empty_title: &'static str,
    /// What an empty list says, below the heading.
    empty_text: &'static str,
) -> impl IntoView {
    view! {
        box(class = "view__wait") {
            {move || {
                if !empty.get() {
                    return ().any();
                }
                if let Some(why) = error.get() {
                    return view! {
                        Empty {
                            EmptyTitle {"This did not load"}
                            EmptyDescription {{why}}
                            Button(
                                variant = ButtonVariant::Outline,
                                size = ButtonSize::Sm,
                                on:click = move |_| retry.run(())
                            ) {"Try again"}
                        }
                    }
                    .any();
                }
                if loading.get() {
                    return view! { Waiting() }.any();
                }
                view! {
                    Empty {
                        EmptyTitle {{empty_title}}
                        EmptyDescription {{empty_text}}
                    }
                }
                .any()
            }}
        }
    }
}
