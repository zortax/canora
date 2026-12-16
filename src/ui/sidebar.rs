//! The panel on the left: the library and the playlists.
//!
//! Every row carries the cover of what it names. A cover says which playlist a row is faster than
//! its name does, and it costs the rasteriser nothing: a picture is a texture, not a drawing.

use zgui::prelude::*;
use zgui::reactive::RwSignal;
use zgui::{component, view};
use zgui_ui::prelude::*;

use crate::models::{ImageRef, LibraryNode, Playlist};
use crate::player::PlayContext;
use crate::ui::Erase;
use crate::ui::art::ArtProps;
use crate::ui::format;
use crate::ui::icons::{IconProps, IconSize, art};
use crate::ui::router::{Route, Router};
use crate::ui::shell::PLATFORM_FRAME;
use crate::ui::state::ui;

/// The class the panel carries.
///
/// A desktop that draws its own window buttons puts them over the panel's top left corner, so the
/// panel leaves the corner to them and starts under them.
const PANEL: &str = if PLATFORM_FRAME {
    "side side--buttons"
} else {
    "side"
};

/// The name and the mark at the top of the panel.
///
/// Empty where the desktop's own window buttons stand in that corner. The strip is still the
/// window's handle there: macOS drags a window by its title bar, which is what the buttons sit in.
fn brand(window: &WindowHandle) -> AnyView {
    if PLATFORM_FRAME {
        return ().any();
    }
    view! {
        row(class = "side__brand", on:pointer_down = window.move_drag_handler()) {
            box(class = "side__logo") {
                Icon(svg = art::WAVE, size = IconSize::Sm)
            }
            text(class = "side__name") {"canora"}
        }
    }
    .any()
}

/// The panel on the left.
#[component]
pub fn Sidebar() -> impl IntoView {
    let context = ui();
    let router = context.router;
    let state = context.state;

    let liked_count = Signal::derive_local(move || {
        let total = state.liked_total.get();
        if total == 0 {
            String::new()
        } else {
            total.to_string()
        }
    });

    let is_liked_route = Signal::derive_local(move || router.current() == Route::Liked);
    let playback = context.playback;
    let liked_plays = Signal::derive_local(move || playback.plays_from(&PlayContext::Liked));

    let window = use_window();

    view! {
        column(class = PANEL) {
            // The panel's own header is part of the window's handle: the strip across the top of
            // the main area is the rest of it, and the two together are the whole width.
            //
            // The desktop's own window buttons stand where this does, so the two swap places: a
            // desktop that draws them keeps the corner, and the panel starts below.
            {brand(&window)}

            column(class = "side__group") {
                text(class = "side__label") {"Library"}
                control(
                    class = "side__item",
                    class:side__item-on = move || is_liked_route.get(),
                    tabindex = Focus::Sequential,
                    on:click = move |_| router.go(Route::Liked)
                ) {
                    // Saved tracks have no cover of their own, so they carry a mark instead.
                    box(class = "side__art side__art-liked") {
                        Icon(svg = art::HEART, size = IconSize::Xs)
                    }
                    text(class = "side__text") {"Liked Songs"}
                    {move || playing_mark(liked_plays.get())}
                    text(class = "side__count") {{move || liked_count.get()}}
                }
            }

            column(class = "side__group side__group-grow") {
                row(class = "side__head") {
                    text(class = "side__label") {"Playlists"}
                    box(class = "side__grow")
                    NewPlaylist()
                }
                scroll(class = "side__list") {
                    PlaylistLinks()
                }
            }
        }
    }
}

/// Makes a playlist.
#[component]
fn NewPlaylist() -> impl IntoView {
    // Held by the state, so a track's menu can open this dialog too.
    let open = ui().state.new_playlist;
    let name = RwSignal::new_local(String::new());

    let create = move || {
        let wanted = name.get_untracked().trim().to_owned();
        if wanted.is_empty() {
            return;
        }
        let track = open.get_untracked().flatten();
        open.set(None);
        name.set(String::new());

        let app = ui();
        let library = app.services.library.clone();
        let router = app.router;
        zgui::reactive::spawn_detached(async move {
            match library.create_playlist(&wanted).await {
                Ok(playlist) => {
                    let Some(id) = playlist.id else { return };
                    match track {
                        // Made from a track's menu: put the track in, and stay where the reader is.
                        Some(track) => match library.add_to_playlist(&id, &track).await {
                            Ok(()) => crate::ui::notify::done(format!("Added to {wanted}")),
                            Err(error) => {
                                tracing::warn!(%error, %id, "cannot add the track");
                                crate::ui::notify::failed(
                                    format!("Could not add to {wanted}"),
                                    &error,
                                );
                            }
                        },
                        // Show what was just made.
                        None => router.go(Route::Playlist(id)),
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "cannot make the playlist");
                    crate::ui::notify::failed("Could not make the playlist", &error);
                }
            }
        });
    };

    let field = Binding::controlled(
        Signal::derive_local(move || name.get()),
        move |text: String| name.set(text),
    );

    view! {
        control(
            class = "side__add",
            tabindex = Focus::Sequential,
            a11y:label = "New playlist",
            on:click = move |_| open.set(Some(None))
        ) {
            Icon(svg = art::PLUS, size = IconSize::Xs)
        }

        Dialog(open = Binding::controlled(
            Signal::derive_local(move || open.get().is_some()),
            move |wanted: bool| {
                if !wanted {
                    open.set(None);
                }
            }
        )) {
            DialogContent {
                DialogHeader {
                    DialogTitle {"New playlist"}
                }
                // Enter makes it, as the button does.
                box(class = "dlg__field", on:key_down = move |ev| {
                    if ev.key == Key::Named(NamedKey::Enter) {
                        create();
                    }
                }) {
                    Input(value = field, placeholder = "Playlist name")
                }
                DialogFooter {
                    DialogClose(variant = ButtonVariant::Outline) {"Cancel"}
                    Button(size = ButtonSize::Sm, on:click = move |_| create()) {"Create"}
                }
            }
        }
    }
}

/// One row per playlist, and one per folder with its playlists under it.
#[component]
fn PlaylistLinks() -> impl IntoView {
    let context = ui();
    let router = context.router;
    let state = context.state;

    view! {
        column(class = "side__items") {
            {move || {
                state
                    .library()
                    .into_iter()
                    .filter_map(|node| match node {
                        LibraryNode::Playlist(playlist) => playlist_link(router, &playlist, false),
                        LibraryNode::Folder { id, name, playlists } => {
                            Some(folder_rows(state, router, &id, &name, &playlists))
                        }
                    })
                    .collect::<Vec<_>>()
            }}
        }
    }
}

/// How long a folder takes to open. Long enough to see, short enough to stay out of the way.
const SWING: std::time::Duration = std::time::Duration::from_millis(140);

/// How tall one row inside a folder is, with the gap below it. This matches the sheet.
const ROW: f64 = 27.0;

/// What separates two rows. This matches the sheet.
const GAP: f64 = 1.0;

/// A folder and, when it is open, what it holds.
fn folder_rows(
    state: crate::ui::state::AppState,
    router: Router,
    id: &str,
    name: &str,
    playlists: &[Playlist],
) -> zgui::view::AnyView {
    let key = id.to_owned();
    let open = Signal::derive_local({
        let key = key.clone();
        move || state.open_folders.with(|open| open.contains(&key))
    });
    let label = format::truncate(name, format::SIDEBAR - 2).into_owned();
    let count = playlists.len().to_string();

    // How far the folder is through opening. The rows stay in place while it moves, and the strip
    // that holds them grows past them, so the list slides out from under the folder's own row.
    let swing = crate::ui::motion::travel(open, SWING);
    // Every row but the last carries the gap below it.
    let rows = f64::from(u32::try_from(playlists.len()).unwrap_or(u32::MAX));
    let tall = (rows * ROW - GAP).max(0.0);
    let inside = Signal::derive_local(move || format!("{:.1}px", swing.get() * tall));

    // The rows are built each time the folder opens: a view cannot be copied, so one list
    // cannot be handed out twice.
    let held: Vec<Playlist> = playlists.to_vec();

    view! {
        control(
            class = "side__item side__folder",
            tabindex = Focus::Sequential,
            on:click = {
                let key = key.clone();
                move |_| state.toggle_folder(&key)
            }
        ) {
            box(
                class = "side__twist",
                style:transform = move || Some(format!("rotate({:.1}deg)", swing.get() * 90.0))
            ) {
                Icon(svg = art::CHEVRON_RIGHT, size = IconSize::Xs)
            }
            text(class = "side__text") {{label.clone()}}
            text(class = "side__count") {{count.clone()}}
        }
        {move || {
            // Nothing is built while the folder is shut, so a closed sidebar draws only its own
            // rows however many playlists the folders hold.
            if swing.get() <= 0.0 {
                return ().any();
            }
            let rows: Vec<_> = held
                .iter()
                .filter_map(|playlist| playlist_link(router, playlist, true))
                .collect();
            view! {
                box(
                    class = "side__inside",
                    style:height = move || Some(inside.get()),
                    style:opacity = move || Some(format!("{:.2}", swing.get()))
                ) {
                    column(class = "side__rows") {{rows}}
                }
            }
            .any()
        }}
    }
    .any()
}

/// One link, or nothing when the playlist carries no identifier.
fn playlist_link(router: Router, playlist: &Playlist, nested: bool) -> Option<zgui::view::AnyView> {
    let id = playlist.id.clone()?;
    let route = Route::Playlist(id.clone());
    let target = route.clone();
    let budget = if nested {
        format::SIDEBAR - 3
    } else {
        format::SIDEBAR
    };
    let name = format::truncate(&playlist.name, budget).into_owned();
    let playback = ui().playback;
    let context = PlayContext::Playlist(id);
    let plays = Signal::derive_local(move || playback.plays_from(&context));
    let images: Vec<ImageRef> = playlist.images.clone();

    let editable = playlist.kind.is_editable();
    let which = RwSignal::new_local(playlist.id.clone()?.0);

    // A right press offers what the playlist's own page offers: play it, and, for one this
    // person owns, rename or delete it.
    let menu = move || {
        let state = ui().state;
        let id = move || crate::models::PlaylistId(which.get_untracked());
        let edits = if editable {
            view! {
                MenuSeparator() {}
                MenuItem(on_select = UnsyncCallback::new(move |()| {
                    state.renaming.set(Some(id()));
                })) {
                    Icon(svg = art::RENAME, size = IconSize::Xs)
                    "Rename"
                }
                MenuItem(
                    destructive = true,
                    on_select = UnsyncCallback::new(move |()| state.deleting.set(Some(id())))
                ) {
                    Icon(svg = art::REMOVE, size = IconSize::Xs)
                    "Delete"
                }
            }
            .any()
        } else {
            ().any()
        };
        view! {
            MenuItem(on_select = UnsyncCallback::new(move |()| {
                crate::ui::edit::play_playlist(id());
            })) {
                Icon(svg = art::PLAY, size = IconSize::Xs)
                "Play"
            }
            {edits}
        }
        .any()
    };

    Some(
        view! {
            ContextMenu {
                ContextMenuTrigger {
                    control(
                        class = "side__item",
                        class:side__item-in = move || nested,
                        class:side__item-on = move || router.current() == route,
                        tabindex = Focus::Sequential,
                        on:click = move |_| router.go(target.clone())
                    ) {
                        Art(
                            images = Signal::stored_local(images.clone()),
                            class = "art side__art",
                            want = 64
                        )
                        text(class = "side__text") {{name.clone()}}
                        {move || playing_mark(plays.get())}
                    }
                }
                ContextMenuContent {
                    {menu()}
                }
            }
        }
        .any(),
    )
}

/// The mark on the row of the list that plays, or nothing.
fn playing_mark(on: bool) -> zgui::view::AnyView {
    if !on {
        return ().any();
    }
    // Still while held, moving while audio runs.
    let playback = ui().playback;
    let wave = crate::ui::wave::use_wave(Signal::derive_local(move || {
        playback.status.get().is_playing()
    }));
    view! {
        box(class = "side__playing") {
            Icon(svg = wave, size = IconSize::Xs, label = "Playing")
        }
    }
    .any()
}
