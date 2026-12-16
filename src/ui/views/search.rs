//! What matches the search.
//!
//! The tabs are built once and keep their choice while the field changes. Only what they show
//! follows the results. The first search reads ten of every kind; a tab of one kind reads ten more
//! at a time as it is scrolled or asked to.
//!
//! The field writes on every keystroke. The request waits a moment after the last one, so typing
//! a word costs one search rather than one per letter, and the last searches are remembered, so
//! coming back to one costs nothing.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Duration;

use zgui::prelude::*;
use zgui::reactive::{LocalStorage, RenderEffect, RwSignal};
use zgui::{component, view};
use zgui_ui::prelude::*;

use crate::models::{SearchKind, SearchResults, Track};
use crate::player::PlayContext;
use crate::ui::Erase;
use crate::ui::cards::{CardItem, card_grid};
use crate::ui::pills::PillsProps;
use crate::ui::state::ui;
use crate::ui::track::TracklistProps;
use crate::ui::views::WaitingProps;

/// How long the field rests before the search goes out.
const SETTLE: Duration = Duration::from_millis(250);

/// How many searches are remembered.
const REMEMBERED: usize = 20;

/// How many songs the overview shows.
const SONGS_SHOWN: usize = 4;

/// How many cards of each kind the overview shows.
const CARDS_SHOWN: usize = 6;

/// The window width from which the tabs stand in the top strip, beside the field, rather than
/// at the head of the results. Below it the strip has no room for them.
pub const TABS_UP_TOP: f32 = 1240.0;

/// Whether the window is wide enough for the tabs to stand in the top strip.
pub fn tabs_up_top() -> Signal<bool, LocalStorage> {
    let size = use_window().size();
    Signal::derive_local(move || size.get().width.0 >= TABS_UP_TOP)
}

/// The tabs that choose a kind of result, with the mark that shows a search is out. The same
/// one stands in the top strip or at the head of the results; both read and write the state.
#[component]
pub fn SearchTabs() -> impl IntoView {
    let state = ui().state;
    view! {
        row(class = "search-tabs") {
            Pills(value = state.search_tab, items = TABS.to_vec())
            // The mark's place is kept while it is away, so the tabs never move.
            box(class = "search-tabs__busy") {
                {move || {
                    if state.search_busy.get() {
                        view! { Spinner(class = "search__busy") }.any()
                    } else {
                        ().any()
                    }
                }}
            }
        }
    }
}

/// The tabs: their keys, and what they say.
const TABS: [(&str, &str); 5] = [
    ("all", "All"),
    ("songs", "Songs"),
    ("artists", "Artists"),
    ("albums", "Albums"),
    ("playlists", "Playlists"),
];

thread_local! {
    /// The last searches and what they found, the most recent first.
    static SEEN: RefCell<VecDeque<(String, SearchResults)>> = const {
        RefCell::new(VecDeque::new())
    };
}

/// What was found for `query` before, if it is still remembered.
fn recall(query: &str) -> Option<SearchResults> {
    SEEN.with_borrow_mut(|seen| {
        let at = seen.iter().position(|(seen, _)| seen == query)?;
        let entry = seen.remove(at)?;
        let results = entry.1.clone();
        seen.push_front(entry);
        Some(results)
    })
}

/// Remembers what was found for `query`.
fn remember(query: &str, results: &SearchResults) {
    SEEN.with_borrow_mut(|seen| {
        seen.retain(|(seen, _)| seen != query);
        seen.push_front((query.to_owned(), results.clone()));
        seen.truncate(REMEMBERED);
    });
}

/// Where the search stands.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Phase {
    /// Nothing asked, or the answer is in.
    Settled,
    /// A search is out.
    Searching,
    /// The last search failed, and why.
    Failed(String),
}

/// What the view shows.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Shape {
    /// The field is empty.
    Prompt,
    /// The first answer is on its way.
    Waiting,
    /// The search failed, and why.
    Failed(String),
    /// Nothing matched.
    Nothing,
    /// Something matched.
    Found,
}

/// What matches the search.
#[component]
pub fn SearchView() -> impl IntoView {
    let app = ui();
    let state = app.state;
    let tab = state.search_tab;
    let results = RwSignal::new_local(SearchResults::default());
    let phase = RwSignal::new_local(Phase::Settled);
    // Bumped by "Try again", to search the same words once more.
    let again = RwSignal::new_local(0_u64);

    // Search when the field settles. A keystroke during the wait replaces the request.
    let watching = RenderEffect::new({
        let app = app.clone();
        move |_| {
            let _ = again.get();
            let query = state.query.get().trim().to_owned();
            if query.is_empty() {
                results.set(SearchResults::default());
                phase.set(Phase::Settled);
                return;
            }
            if let Some(found) = recall(&query) {
                results.set(found);
                phase.set(Phase::Settled);
                return;
            }

            phase.set(Phase::Searching);
            let app = app.clone();
            spawn_local(async move {
                tokio::time::sleep(SETTLE).await;
                // A newer keystroke owns the field now. Drop this one.
                if state.query.get_untracked().trim() != query {
                    return;
                }
                let answer = app.services.api.search(&query).await;
                if state.query.get_untracked().trim() != query {
                    return;
                }
                match answer {
                    Ok(found) => {
                        remember(&query, &found);
                        results.set(found);
                        phase.set(Phase::Settled);
                    }
                    Err(error) => {
                        tracing::warn!(%error, "cannot search");
                        phase.set(Phase::Failed(error.to_string()));
                    }
                }
            });
        }
    });
    on_cleanup_local(move || drop(watching));

    // Reads the next page of one kind, one page at a time.
    let paging = Rc::new(Cell::new(false));
    let more: Rc<dyn Fn(SearchKind)> = {
        let app = app.clone();
        Rc::new(move |kind: SearchKind| {
            if paging.get() || !results.with_untracked(|it| it.has_more(kind)) {
                return;
            }
            paging.set(true);
            let query = state.query.get_untracked().trim().to_owned();
            let offset = u32::try_from(results.with_untracked(|it| it.count(kind))).unwrap_or(0);
            let (app, paging) = (app.clone(), paging.clone());
            spawn_local(async move {
                match app
                    .services
                    .api
                    .search_page(&query, Some(kind), offset)
                    .await
                {
                    Ok(page) if state.query.get_untracked().trim() == query => {
                        results.update(|it| it.extend(kind, page));
                        results.with_untracked(|it| remember(&query, it));
                    }
                    Ok(_) => {}
                    Err(error) => tracing::warn!(%error, "cannot read more results"),
                }
                paging.set(false);
            });
        })
    };

    let shape = Memo::new(move |_| {
        if state.query.with(|it| it.trim().is_empty()) {
            return Shape::Prompt;
        }
        let empty = results.with(SearchResults::is_empty);
        match phase.get() {
            Phase::Failed(why) => Shape::Failed(why),
            Phase::Searching if empty => Shape::Waiting,
            _ if empty => Shape::Nothing,
            _ => Shape::Found,
        }
    });
    // Shared, so the mark shows beside the tabs in the top strip as well.
    let busy = RenderEffect::new(move |_| state.search_busy.set(phase.get() == Phase::Searching));
    on_cleanup_local(move || {
        drop(busy);
        state.search_busy.set(false);
    });
    let up_top = tabs_up_top();

    view! {
        column(class = "view search") {
            {move || {
                if up_top.get() {
                    ().any()
                } else {
                    view! {
                        row(class = "search__bar") {
                            SearchTabs()
                        }
                    }
                    .any()
                }
            }}
            {move || body(shape.get(), tab.get(), results, tab, again, more.clone())}
        }
    }
}

/// What the view shows below the tabs.
fn body(
    shape: Shape,
    chosen: String,
    results: RwSignal<SearchResults, LocalStorage>,
    tab: RwSignal<String, LocalStorage>,
    again: RwSignal<u64, LocalStorage>,
    more: Rc<dyn Fn(SearchKind)>,
) -> AnyView {
    match shape {
        Shape::Prompt => view! {
            Empty {
                EmptyTitle {"Search Spotify"}
                EmptyDescription {"Find songs, artists, albums and playlists."}
            }
        }
        .any(),
        Shape::Waiting => view! { Waiting() }.any(),
        Shape::Failed(why) => view! {
            Empty {
                EmptyTitle {"The search did not go through"}
                EmptyDescription {{why}}
                Button(
                    variant = ButtonVariant::Outline,
                    size = ButtonSize::Sm,
                    on:click = move |_| again.update(|it| *it += 1)
                ) {"Try again"}
            }
        }
        .any(),
        Shape::Nothing => view! {
            Empty {
                EmptyTitle {"Nothing found"}
                EmptyDescription {"Try other words, or check the spelling."}
            }
        }
        .any(),
        Shape::Found => match chosen.as_str() {
            "songs" => songs(results, more),
            "artists" => cards_of(results, SearchKind::Artists, more),
            "albums" => cards_of(results, SearchKind::Albums, more),
            "playlists" => cards_of(results, SearchKind::Playlists, more),
            _ => overview(results, tab),
        },
    }
}

/// The best of every kind, with a way to see all of one.
fn overview(
    results: RwSignal<SearchResults, LocalStorage>,
    tab: RwSignal<String, LocalStorage>,
) -> AnyView {
    let first = Signal::derive_local(move || {
        results.with(|it| {
            Rc::new(
                it.tracks
                    .iter()
                    .take(SONGS_SHOWN)
                    .cloned()
                    .collect::<Vec<Track>>(),
            )
        })
    });
    let top = Memo::new(move |_| {
        results.with(|it| {
            it.artists
                .first()
                .map(CardItem::artist)
                .or_else(|| it.albums.first().map(|album| CardItem::album(album, true)))
        })
    });
    let has_songs = Signal::derive_local(move || first.with(|it| !it.is_empty()));

    view! {
        scroll(class = "search__pane") {
            row(class = "search__lead") {
                {move || match top.get() {
                    Some(item) => view! {
                        column(class = "search__top") {
                            text(class = "sect__label") {"Top result"}
                            {card_grid(vec![item])}
                        }
                    }
                    .any(),
                    None => ().any(),
                }}
                {move || {
                    if !has_songs.get() {
                        return ().any();
                    }
                    view! {
                        column(class = "search__songs") {
                            {heading("Songs", "songs", tab)}
                            box(class = "search__songs-list") {
                                Tracklist(
                                    tracks = first,
                                    context = Signal::stored_local(PlayContext::Adhoc)
                                )
                            }
                        }
                    }
                    .any()
                }}
            }
            {move || row_of(results, tab, "Artists", "artists", |it| {
                it.artists.iter().take(CARDS_SHOWN).map(CardItem::artist).collect()
            })}
            {move || row_of(results, tab, "Albums", "albums", |it| {
                it.albums
                    .iter()
                    .take(CARDS_SHOWN)
                    .map(|album| CardItem::album(album, true))
                    .collect()
            })}
            {move || row_of(results, tab, "Playlists", "playlists", |it| {
                it.playlists
                    .iter()
                    .take(CARDS_SHOWN)
                    .filter_map(CardItem::playlist)
                    .collect()
            })}
        }
    }
    .any()
}

/// A heading with a way to the tab of its kind.
fn heading(title: &'static str, key: &'static str, tab: RwSignal<String, LocalStorage>) -> AnyView {
    view! {
        row(class = "search__heading") {
            text(class = "sect__label") {{title}}
            box(class = "search__gap") {}
            Button(
                variant = ButtonVariant::Ghost,
                size = ButtonSize::Sm,
                on:click = move |_| tab.set(key.to_owned())
            ) {"Show all"}
        }
    }
    .any()
}

/// One row of cards in the overview, or nothing when none matched.
fn row_of(
    results: RwSignal<SearchResults, LocalStorage>,
    tab: RwSignal<String, LocalStorage>,
    title: &'static str,
    key: &'static str,
    pick: impl Fn(&SearchResults) -> Vec<CardItem>,
) -> AnyView {
    let items = results.with(pick);
    if items.is_empty() {
        return ().any();
    }
    view! {
        column(class = "search__row") {
            {heading(title, key, tab)}
            {card_grid(items)}
        }
    }
    .any()
}

/// Every song that matched, read further as the list is scrolled.
fn songs(results: RwSignal<SearchResults, LocalStorage>, more: Rc<dyn Fn(SearchKind)>) -> AnyView {
    if results.with_untracked(|it| it.tracks.is_empty()) {
        return none_of("songs");
    }
    let tracks = Signal::derive_local(move || results.with(|it| Rc::new(it.tracks.clone())));
    view! {
        column(class = "search__list") {
            Tracklist(
                tracks = tracks,
                context = Signal::stored_local(PlayContext::Adhoc),
                near_end = UnsyncCallback::new(move |()| more(SearchKind::Tracks))
            )
        }
    }
    .any()
}

/// Every artist, album or playlist that matched, with a way to read more.
fn cards_of(
    results: RwSignal<SearchResults, LocalStorage>,
    kind: SearchKind,
    more: Rc<dyn Fn(SearchKind)>,
) -> AnyView {
    if results.with_untracked(|it| it.count(kind)) == 0 {
        return none_of(match kind {
            SearchKind::Artists => "artists",
            SearchKind::Albums => "albums",
            _ => "playlists",
        });
    }
    let items = move || {
        results.with(|it| match kind {
            SearchKind::Artists => it.artists.iter().map(CardItem::artist).collect::<Vec<_>>(),
            SearchKind::Albums => it
                .albums
                .iter()
                .map(|album| CardItem::album(album, true))
                .collect(),
            SearchKind::Playlists => it.playlists.iter().filter_map(CardItem::playlist).collect(),
            SearchKind::Tracks => Vec::new(),
        })
    };
    let has_more = Signal::derive_local(move || results.with(|it| it.has_more(kind)));

    view! {
        scroll(class = "search__pane") {
            {move || card_grid(items())}
            {move || {
                if !has_more.get() {
                    return ().any();
                }
                let more = more.clone();
                view! {
                    row(class = "search__more") {
                        Button(
                            variant = ButtonVariant::Outline,
                            size = ButtonSize::Sm,
                            on:click = move |_| more(kind)
                        ) {"Show more"}
                    }
                }
                .any()
            }}
        }
    }
    .any()
}

/// What a tab says when none of its kind matched.
fn none_of(what: &'static str) -> AnyView {
    let title = format!("No {what} match");
    view! {
        Empty {
            EmptyTitle {{title}}
            EmptyDescription {"The other tabs may have something."}
        }
    }
    .any()
}
