//! Covers in a grid: albums, artists and playlists, wherever they are listed.

use zgui::prelude::*;
use zgui::{component, view};

use crate::models::{Album, Artist, ImageRef, Playlist};
use crate::ui::Erase;
use crate::ui::art::ArtProps;
use crate::ui::format;
use crate::ui::router::Route;
use crate::ui::state::ui;

/// One card: what it shows and where it leads.
#[derive(Debug, Clone, PartialEq)]
pub struct CardItem {
    pub route: Route,
    pub images: Vec<ImageRef>,
    pub title: String,
    pub note: String,
    /// Whether the cover is round, as an artist's portrait is.
    pub round: bool,
}

impl CardItem {
    #[must_use]
    pub fn artist(artist: &Artist) -> Self {
        Self {
            route: Route::Artist(artist.id.clone()),
            images: artist.images.clone(),
            title: artist.name.clone(),
            note: "Artist".to_owned(),
            round: true,
        }
    }

    /// An album, noted with its year, or with its artists when `by` is set.
    #[must_use]
    pub fn album(album: &Album, by: bool) -> Self {
        let note = if by {
            album
                .artists
                .iter()
                .map(|it| it.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        } else {
            album.year.map(|year| year.to_string()).unwrap_or_default()
        };
        Self {
            route: Route::Album(album.id.clone()),
            images: album.images.clone(),
            title: album.name.clone(),
            note,
            round: false,
        }
    }

    #[must_use]
    pub fn playlist(playlist: &Playlist) -> Option<Self> {
        let owner = match &playlist.kind {
            crate::models::PlaylistKind::Followed { owner_name } if !owner_name.is_empty() => {
                format!("By {owner_name}")
            }
            _ => "Playlist".to_owned(),
        };
        Some(Self {
            route: Route::Playlist(playlist.id.clone()?),
            images: playlist.images.clone(),
            title: playlist.name.clone(),
            note: owner,
            round: false,
        })
    }
}

/// One cover with its title and note.
#[component]
pub fn Card(
    /// What it shows.
    item: CardItem,
) -> impl IntoView {
    let router = ui().router;
    let CardItem {
        route,
        images,
        title,
        note,
        round,
    } = item;
    let title = format::truncate(&title, format::CARD).into_owned();
    let note = format::truncate(&note, format::CARD).into_owned();
    let art = if round {
        "art art-card art-round"
    } else {
        "art art-card"
    };

    view! {
        control(
            class = "card",
            tabindex = Focus::Sequential,
            on:click = move |_| router.go(route.clone())
        ) {
            Art(images = Signal::stored_local(images), class = art, want = 300)
            text(class = "card__title") {{title}}
            text(class = "card__note") {{note}}
        }
    }
}

/// Cards laid out in as many columns as fit. It does not scroll: the view around it does.
pub fn card_grid(items: Vec<CardItem>) -> AnyView {
    let cards = items
        .into_iter()
        .map(|item| view! { Card(item = item) }.any())
        .collect::<Vec<_>>();
    view! {
        box(class = "cards") {
            {cards}
        }
    }
    .any()
}
