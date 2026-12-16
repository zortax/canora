//! The rows a list of tracks is made of.
//!
//! A row shows a cover or a number, a title, an artist and a length. A saved track shows a filled
//! heart; an unsaved one shows an open heart while the pointer is over it.
//!
//! One click plays. The framework declares a double-click event and never sends one, and this
//! interface has nothing a first click could select, so a single click is what plays a track.
//! Clicks on the heart stop where they land.
//!
//! Work a menu item starts runs detached. Choosing an item closes the menu, and a task owned by
//! the menu would be cancelled where it stood — which for a station is halfway through reading it.

use std::rc::Rc;

use zgui::prelude::*;
use zgui::reactive::{Memo, RwSignal};
use zgui::{component, view};
use zgui_ui::prelude::*;

use crate::models::{Track, TrackId};
use crate::player::PlayContext;
use crate::ui::Erase;
use crate::ui::art::ArtProps;
use crate::ui::format;
use crate::ui::icons::{IconProps, IconSize, art};
use crate::ui::like::LikeButtonProps;
use crate::ui::router::Route;
use crate::ui::state::ui;

/// How tall one row is. The list measures itself by this, so it must match the sheet.
pub const ROW_HEIGHT: f32 = 34.0;

/// How many rows are drawn beyond the ones on the screen.
const OVERSCAN: usize = 6;

/// How close to the last row a built row has to be for the list to ask for more.
const NEAR_END: usize = 8;

/// A list of tracks.
///
/// Only the rows on the screen are built. A playlist of ten thousand tracks costs the same as one
/// of thirty.
///
/// The list keys its rows by position, and a row is built once. So each row watches which track
/// sits at its position and builds itself again when that changes: a list read again with the
/// same length shows the new tracks at once, rather than after they have been scrolled away and
/// back.
#[component]
pub fn Tracklist(
    /// The tracks to show.
    #[prop(into)]
    tracks: Signal<Rc<Vec<Track>>, zgui::reactive::LocalStorage>,
    /// Where the tracks came from. Playing one plays the rest.
    #[prop(into)]
    context: Signal<PlayContext, zgui::reactive::LocalStorage>,
    /// Whether to show the number of each track on its album.
    #[prop(default = false)]
    album_numbers: bool,
    /// Called when a row near the end is built: the reader is nearly there, and a list read in
    /// pages fetches the next. It may be called more than once for the same end.
    #[prop(optional)]
    near_end: Option<UnsyncCallback<()>>,
) -> impl IntoView {
    let count = Signal::derive_local(move || tracks.with(|tracks| tracks.len()));

    view! {
        VirtualList(
            count = count,
            row_size = ROW_HEIGHT,
            overscan = OVERSCAN,
            label = "Tracks",
            class = "list",
            row = move |index: usize| {
                // Which track sits here, compared in full. A different track rebuilds the row,
                // and so does the same track with its name or cover filled in later; a page
                // arriving behind it leaves it alone.
                let here = Memo::new(move |_| tracks.with(|tracks| tracks.get(index).cloned()));
                move || {
                    if here.with(Option::is_none) {
                        return ().any();
                    }
                    let all = tracks.get_untracked();
                    if let Some(near_end) = near_end
                        && index + NEAR_END >= all.len()
                    {
                        near_end.run(());
                    }
                    view! {
                        TrackRow(
                            index = index,
                            all = all,
                            tracks = tracks,
                            context = context.get_untracked(),
                            album_numbers = album_numbers
                        )
                    }
                    .any()
                }
            }
        )
    }
}

/// One track.
#[component]
pub fn TrackRow(
    /// Where it sits in the list.
    index: usize,
    /// The list as it was when the row was built. The row draws `all[index]`.
    all: Rc<Vec<Track>>,
    /// The list as it is now. A press reads it, so a row built before the last page arrived still
    /// plays the whole list.
    #[prop(into)]
    tracks: Signal<Rc<Vec<Track>>, zgui::reactive::LocalStorage>,
    /// Where the list came from.
    context: PlayContext,
    /// Whether to show the number of the track on its album.
    #[prop(default = false)]
    album_numbers: bool,
) -> impl IntoView {
    let app = ui();
    let state = app.state;
    let playback = app.playback;
    let current = app.current.clone();

    // Borrowed for the length of this build. Everything below takes the one field it needs, so a
    // mount copies a title and a line of artists rather than the whole record twice over.
    let Some(track) = all.get(index) else {
        return ().any();
    };
    let playable = track.playable;

    let id = track.id.clone();
    let playing = Signal::derive_local({
        let id = Some(id.clone());
        move || current.is_selected(&id)
    });
    // Audio running on this row, rather than merely loaded on it.
    let running = Signal::derive_local(move || playing.get() && playback.status.get().is_playing());
    let is_liked = Signal::derive_local({
        let id = id.clone();
        move || state.is_liked(&id)
    });

    let number = if album_numbers {
        track.track_number.to_string()
    } else {
        (index + 1).to_string()
    };
    let title = format::truncate(&track.name, format::TITLE).into_owned();
    let artist_line = format::truncate(&track.artist_line(), format::ARTIST).into_owned();
    let length = format::duration(track.duration);
    // The one identifier the link needs, rather than every artist the track has: a row shows the
    // names as one line and offers a link only when there is no question which artist it means.
    let lone_artist = (track.artists.len() == 1).then(|| track.artists[0].id.clone());

    // Plays the list from here, reading the list as it is at the press. A press on the track
    // that is already loaded from this same list holds or resumes it rather than starting it
    // again. The same track in another list plays from that list instead; a row with no list
    // behind it, in search or on an artist, has nowhere else to play from, so it holds too.
    let play: Rc<dyn Fn()> = {
        let app = app.clone();
        let context = context.clone();
        let id = id.clone();
        Rc::new(move || {
            let same_list = context == PlayContext::Adhoc
                || playback
                    .playing
                    .with_untracked(|it| it.as_ref().is_some_and(|it| it.context == context));
            if playing.get_untracked() && same_list {
                app.services.player.toggle_play();
                return;
            }
            let all = tracks.get_untracked();
            // The row was built from an older list. Play the track it shows, wherever it now is.
            let at = if all.get(index).is_some_and(|it| it.id == id) {
                Some(index)
            } else {
                all.iter().position(|it| it.id == id)
            };
            if let Some(at) = at {
                app.services
                    .player
                    .play_tracks((*all).clone(), at, context.clone());
            }
        })
    };

    // One artist is a link. Several are a line of text: which one a click meant would be a guess.
    let artist_view = if let Some(id) = lone_artist {
        let router = app.router;
        let name = artist_line.clone();
        view! {
            control(
                class = "trk__artist trk__link",
                tabindex = Focus::Sequential,
                on:click:stop = move |_| router.go(Route::Artist(id.clone()))
            ) {{name.clone()}}
        }
        .any()
    } else {
        view! { text(class = "trk__artist") {{artist_line.clone()}} }.any()
    };

    // What the row that plays carries in place of its number: a wave while audio runs, and the
    // play mark while it is held.
    let wave = crate::ui::wave::use_wave(running);
    let sign = Signal::derive_local(move || if running.get() { wave.get() } else { art::PLAY });

    // A playlist shows the cover of each track. An album shows numbers: every track there
    // carries the same cover, and twelve copies of it say less than 1 to 12.
    let lead = if album_numbers {
        view! {
            box(class = "trk__mark", class:trk__mark-on = move || playing.get()) {
                text(class = "trk__num") {{number.clone()}}
                box(class = "trk__sign") {
                    Icon(svg = sign, size = IconSize::Xs)
                }
            }
        }
        .any()
    } else {
        // Read here rather than above: an album row shows a number and never touches the covers,
        // so lifting them out unconditionally copied a vector per mount for half the lists that
        // exist.
        let images = track
            .album
            .as_ref()
            .map(|album| album.images.clone())
            .unwrap_or_default();
        view! {
            Art(images = Signal::stored_local(images), class = "art art-row", want = 64)
            box(
                class = "trk__mark trk__mark-over",
                class:trk__mark-on = move || playing.get()
            ) {
                box(class = "trk__sign") {
                    Icon(svg = sign, size = IconSize::Xs)
                }
            }
        }
        .any()
    };

    let on_row = play.clone();
    let heart_id = Signal::stored_local(Some(id.clone()));
    let menu = {
        let id = id.clone();
        move || {
            let found = tracks.with_untracked(|all| {
                all.get(index)
                    .filter(|it| it.id == id)
                    .or_else(|| all.iter().find(|it| it.id == id))
                    .cloned()
            });
            match found {
                Some(track) => view! {
                    TrackMenu(track = track, context = context.clone(), play = play.clone())
                }
                .any(),
                None => ().any(),
            }
        }
    };
    // The row keeps its hover colour while its menu is open, so it is clear what the menu is for.
    let menu_open = RwSignal::new_local(false);
    view! {
        ContextMenu(on_open_change = UnsyncCallback::new(move |open| menu_open.set(open))) {
            ContextMenuTrigger {
                row(
                    class = "trk",
                    class:trk-menu = move || menu_open.get(),
                    class:trk-on = move || playing.get(),
                    class:trk-off = move || !playable,
                    class:trk-liked = move || is_liked.get(),
                    tabindex = Focus::Sequential,
                    // Only the primary button plays. A right press opens the menu, and a track
                    // already playing carries on.
                    on:click = move |ev: &mut EventCx<'_, events::Click>| {
                        if ev.button != Some(PointerButton::Secondary) {
                            on_row();
                        }
                    }
                ) {
                    box(class = "trk__lead") {
                        {lead}
                    }
                    column(class = "trk__main") {
                        text(class = "trk__title") {{title.clone()}}
                        {artist_view}
                    }
                    row(class = "trk__acts") {
                        LikeButton(id = heart_id, class = "trk__like")
                    }
                    text(class = "trk__time") {{length.clone()}}
                }
            }
            ContextMenuContent {
                // The menu is built when it opens, so it reads the list as it is then.
                {menu()}
            }
        }
    }
    .any()
}

/// What a track offers.
#[component]
fn TrackMenu(
    /// Which track.
    track: Track,
    /// Where the list came from. A playlist this person owns may lose the track.
    context: PlayContext,
    /// Plays it where it sits.
    play: Rc<dyn Fn()>,
) -> impl IntoView {
    let app = ui();
    let router = app.router;

    let album = track.album.as_ref().map(|album| album.id.clone());
    let artist = track.artists.first().map(|artist| artist.id.clone());
    let id = track.id.clone();

    let radio: Rc<dyn Fn()> = {
        let app = app.clone();
        let id = id.clone();
        Rc::new(move || start_radio(&app, id.clone()))
    };
    let queue: Rc<dyn Fn()> = {
        let app = app.clone();
        let track = track.clone();
        Rc::new(move || app.services.player.play_next(track.clone()))
    };

    // The playlists this person may add to. The list is rebuilt on every open, so a playlist
    // made a moment ago is already there.
    // Hold the track in a signal, so this closure carries nothing but copyable handles and can
    // be built again on every open.
    let which = RwSignal::new_local(id.clone());
    let add_to = move || {
        let app = ui();
        {
            let app = app.clone();
            app.state
                .playlists
                .get()
                .into_iter()
                .filter(|playlist| playlist.kind.is_editable())
                .filter_map(|playlist| {
                    let target = playlist.id.clone()?;
                    let name = crate::ui::format::truncate(&playlist.name, 28).into_owned();
                    let app = app.clone();
                    Some(
                        view! {
                            MenuItem(on_select = UnsyncCallback::new(move |()| {
                                add_track(&app, target.clone(), which.get_untracked());
                            })) {{name.clone()}}
                        }
                        .any(),
                    )
                })
                .collect::<Vec<_>>()
        }
    };

    // Build the navigation entries first. A block that follows a childless element is read as
    // that element's children, so the separator travels with them.
    let mut nav: Vec<zgui::view::AnyView> = Vec::new();

    // A track can leave only a playlist this person owns.
    if let PlayContext::Playlist(from) = &context {
        let editable = app.state.playlists.with(|playlists| {
            playlists
                .iter()
                .any(|it| it.id.as_ref() == Some(from) && it.kind.is_editable())
        });
        if editable {
            let from = from.clone();
            let app = app.clone();
            let track = id.clone();
            nav.push(view! { MenuSeparator() }.any());
            nav.push(
                view! {
                    MenuItem(
                        destructive = true,
                        on_select = UnsyncCallback::new(move |()| {
                            remove_track(&app, from.clone(), track.clone());
                        })
                    ) {
                        Icon(svg = art::REMOVE, size = IconSize::Xs)
                        "Remove from this playlist"
                    }
                }
                .any(),
            );
        }
    }
    if artist.is_some() || album.is_some() {
        nav.push(view! { MenuSeparator() }.any());
    }
    if let Some(id) = artist {
        nav.push(
            view! {
                MenuItem(on_select = UnsyncCallback::new(move |()| {
                    router.go(Route::Artist(id.clone()));
                })) {
                    Icon(svg = art::ARTIST, size = IconSize::Xs)
                    "Go to artist"
                }
            }
            .any(),
        );
    }
    if let Some(id) = album {
        nav.push(
            view! {
                MenuItem(on_select = UnsyncCallback::new(move |()| {
                    router.go(Route::Album(id.clone()));
                })) {
                    Icon(svg = art::ALBUM, size = IconSize::Xs)
                    "Go to album"
                }
            }
            .any(),
        );
    }

    view! {
        MenuItem(on_select = UnsyncCallback::new(move |()| play())) {
            Icon(svg = art::PLAY, size = IconSize::Xs)
            "Play"
        }
        MenuItem(on_select = UnsyncCallback::new(move |()| queue())) {
            Icon(svg = art::QUEUE, size = IconSize::Xs)
            "Play next"
        }
        MenuItem(on_select = UnsyncCallback::new(move |()| radio())) {
            Icon(svg = art::RADIO, size = IconSize::Xs)
            "Go to song radio"
        }
        MenuSub {
            MenuSubTrigger {
                Icon(svg = art::ADD_TO_PLAYLIST, size = IconSize::Xs)
                "Add to playlist"
            }
            MenuSubContent {
                MenuItem(on_select = UnsyncCallback::new(move |()| {
                    ui().state.new_playlist.set(Some(Some(which.get_untracked())));
                })) {
                    Icon(svg = art::PLUS, size = IconSize::Xs)
                    "New playlist…"
                }
                MenuSeparator() {}
                {add_to}
            }
        }
        {nav}
    }
}

/// Adds a track to a playlist.
///
/// Say what happened: a playlist this person does not own answers with a refusal, and a silent
/// menu would leave them guessing.
fn add_track(app: &Rc<crate::ui::state::Ui>, playlist: crate::models::PlaylistId, track: TrackId) {
    let library = app.services.library.clone();
    let name = playlist_name(app, &playlist);
    zgui::reactive::spawn_detached(async move {
        match library.add_to_playlist(&playlist, &track).await {
            Ok(()) => crate::ui::notify::done(format!("Added to {name}")),
            Err(error) => {
                tracing::warn!(%error, %playlist, "cannot add the track");
                crate::ui::notify::failed(format!("Could not add to {name}"), &error);
            }
        }
    });
}

/// Takes a track out of a playlist.
fn remove_track(
    app: &Rc<crate::ui::state::Ui>,
    playlist: crate::models::PlaylistId,
    track: TrackId,
) {
    let library = app.services.library.clone();
    let name = playlist_name(app, &playlist);
    zgui::reactive::spawn_detached(async move {
        match library.remove_from_playlist(&playlist, &track).await {
            Ok(()) => crate::ui::notify::done(format!("Removed from {name}")),
            Err(error) => {
                tracing::warn!(%error, %playlist, "cannot remove the track");
                crate::ui::notify::failed(format!("Could not remove from {name}"), &error);
            }
        }
    });
}

/// What a playlist is called, for a message about it.
fn playlist_name(app: &Rc<crate::ui::state::Ui>, id: &crate::models::PlaylistId) -> String {
    app.state
        .known_playlist(id)
        .map_or_else(|| "the playlist".to_owned(), |it| it.name)
}

/// Opens the station built around `seed`.
///
/// The view reads the station itself, so this only says where to go.
pub fn start_radio(app: &Rc<crate::ui::state::Ui>, seed: TrackId) {
    app.router.go(Route::Radio(seed));
}
