//! One playlist.
//!
//! A playlist somebody else owns, such as Discover Weekly, is read here and edited nowhere: the
//! menu that renames and deletes is shown only for a playlist this person owns.

use zgui::prelude::*;
use zgui::reactive::RwSignal;
use zgui::{component, view};
use zgui_ui::prelude::*;

use crate::models::{Playlist, PlaylistId, PlaylistKind};
use crate::player::PlayContext;
use crate::ui::Erase;
use crate::ui::format;
use crate::ui::icons::{IconProps, IconSize, art};
use crate::ui::router::Route;
use crate::ui::state::ui;
use crate::ui::track::TracklistProps;
use crate::ui::views::ListStatusProps;
use crate::ui::views::header::HeaderProps;

/// One playlist.
#[component]
pub fn PlaylistView(
    /// Which playlist.
    id: PlaylistId,
) -> impl IntoView {
    let app = ui();
    let library = app.services.library.clone();
    let list = {
        let id = id.clone();
        crate::ui::list::follow(crate::cache::ListKey::Playlist(id.0.clone()), move |why| {
            let library = library.clone();
            let id = id.clone();
            async move { library.sync_playlist(id, why).await }
        })
    };
    let tracks = list.tracks;

    // The name and the cover follow the sidebar, so a rename shows here too. A playlist the
    // sidebar does not hold, opened from search, is read once on its own.
    let stray = RwSignal::new_local(Option::<Playlist>::None);
    let playlist = {
        let id = id.clone();
        let state = app.state;
        Signal::derive_local(move || {
            state
                .playlists
                .with(|all| all.iter().find(|it| it.id.as_ref() == Some(&id)).cloned())
                .or_else(|| stray.get())
        })
    };
    if app.state.known_playlist(&id).is_none() {
        let app = app.clone();
        let id = id.clone();
        spawn_local(async move {
            match app.services.api.playlist(&id).await {
                Ok(found) => stray.set(Some(found)),
                Err(error) => tracing::warn!(%error, %id, "cannot read the playlist"),
            }
        });
    }

    let context = Signal::stored_local(PlayContext::Playlist(id.clone()));

    let title = Signal::derive_local(move || {
        playlist.with(|playlist| {
            playlist
                .as_ref()
                .map(|it| it.name.clone())
                .unwrap_or_default()
        })
    });

    let kind = Signal::derive_local(move || {
        playlist.with(|playlist| match playlist.as_ref().map(|it| &it.kind) {
            Some(PlaylistKind::Followed { owner_name }) => format!("Playlist · {owner_name}"),
            _ => "Playlist".to_owned(),
        })
    });

    let images = Signal::derive_local(move || {
        playlist.with(|playlist| {
            playlist
                .as_ref()
                .map(|it| it.images.clone())
                .unwrap_or_default()
        })
    });

    let summary = Signal::derive_local(move || {
        let tracks = tracks.get();
        let length = tracks.iter().map(|track| track.duration).sum();
        format::summary(tracks.len() as u32, length)
    });

    let editable = Signal::derive_local(move || {
        playlist.with(|it| it.as_ref().map(|it| it.kind.is_editable()).unwrap_or(false))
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
            ) {
                {move || {
                    if editable.get() {
                        view! { PlaylistMenu(id = id.clone(), playlist = playlist) }.any()
                    } else {
                        ().any()
                    }
                }}
            }
            ListStatus(
                empty = Signal::derive_local(move || tracks.with(|it| it.is_empty())),
                loading = list.loading,
                error = list.error,
                retry = UnsyncCallback::new(move |()| list.retry()),
                empty_title = "Nothing here yet",
                empty_text = "This playlist holds no songs."
            )
            box(class = "view__list") {
                Tracklist(tracks = tracks, context = context)
            }
        }
    }
}

/// What may be done to a playlist this person owns.
///
/// Every callback here reads its playlist from a signal and the services from context, so each one
/// captures nothing but copyable handles. A menu is rebuilt on every open, and a callback that
/// held anything else could not be built twice.
#[component]
fn PlaylistMenu(
    /// Which playlist.
    id: PlaylistId,
    /// What is known about it.
    playlist: Signal<Option<Playlist>, zgui::reactive::LocalStorage>,
) -> impl IntoView {
    let which = RwSignal::new_local(id);
    let renaming = RwSignal::new_local(false);
    let confirming = RwSignal::new_local(false);
    let name = RwSignal::new_local(String::new());

    let start_rename = move |()| {
        name.set(playlist.with(|it| it.as_ref().map(|it| it.name.clone()).unwrap_or_default()));
        renaming.set(true);
    };

    let commit_rename = move || {
        let wanted = name.get_untracked().trim().to_owned();
        let id = which.get_untracked();
        if wanted.is_empty() {
            return;
        }
        renaming.set(false);

        let app = ui();
        // Show the new name at once, and put the old one back if Spotify refuses.
        let previous = playlist.with_untracked(|it| it.as_ref().map(|it| it.name.clone()));
        set_name(app.state, &id, &wanted);

        let services = app.services.clone();
        let state = app.state;
        zgui::reactive::spawn_detached(async move {
            match services.api.rename_playlist(&id, &wanted).await {
                // Keep the new name, so the next start shows it before the rootlist is read.
                Ok(_) => {
                    if let Some(found) = state.known_playlist(&id) {
                        services.cache.put_playlist(&found).await;
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, %id, "cannot rename the playlist");
                    crate::ui::notify::failed("Could not rename the playlist", &error);
                    if let Some(previous) = previous {
                        set_name(state, &id, &previous);
                    }
                }
            }
        });
    };

    let delete = move |()| {
        let id = which.get_untracked();
        let app = ui();
        let services = app.services.clone();
        let state = app.state;
        let router = app.router;
        zgui::reactive::spawn_detached(async move {
            match services.api.unfollow_playlist(&id).await {
                Ok(()) => {
                    services.cache.remove_playlist(&id).await;
                    state
                        .playlists
                        .update(|playlists| playlists.retain(|it| it.id.as_ref() != Some(&id)));
                    router.go(Route::Liked);
                }
                Err(error) => {
                    tracing::warn!(%error, %id, "cannot remove the playlist");
                    crate::ui::notify::failed("Could not remove the playlist", &error);
                }
            }
        });
    };

    let field = Binding::controlled(
        Signal::derive_local(move || name.get()),
        move |text: String| name.set(text),
    );

    view! {
        DropdownMenu {
            DropdownMenuTrigger(variant = ButtonVariant::Ghost, size = ButtonSize::IconSm) {
                Icon(svg = art::ELLIPSIS, size = IconSize::Sm, label = "More")
            }
            DropdownMenuContent {
                MenuItem(on_select = UnsyncCallback::new(start_rename)) {
                    Icon(svg = art::RENAME, size = IconSize::Xs)
                    "Rename"
                }
                MenuSeparator()
                MenuItem(
                    destructive = true,
                    on_select = UnsyncCallback::new(move |()| confirming.set(true))
                ) {
                    Icon(svg = art::REMOVE, size = IconSize::Xs)
                    "Delete"
                }
            }
        }

        Dialog(open = Binding::controlled(
            Signal::derive_local(move || renaming.get()),
            move |open: bool| renaming.set(open)
        )) {
            DialogContent {
                DialogHeader {
                    DialogTitle {"Rename playlist"}
                }
                // Enter saves, as the button does.
                box(class = "dlg__field", on:key_down = move |ev| {
                    if ev.key == Key::Named(NamedKey::Enter) {
                        commit_rename();
                    }
                    // Typing stays in the field. Escape and Tab still reach the dialog.
                    if !matches!(ev.key, Key::Named(NamedKey::Escape | NamedKey::Tab)) {
                        ev.stop_propagation();
                    }
                }) {
                    Input(value = field, placeholder = "Playlist name")
                }
                DialogFooter {
                    DialogClose(variant = ButtonVariant::Outline) {"Cancel"}
                    Button(size = ButtonSize::Sm, on:click = move |_| commit_rename()) {"Save"}
                }
            }
        }

        // Deleting asks first: a stray click is not consent, and Spotify keeps no undo here.
        AlertDialog(open = Binding::controlled(
            Signal::derive_local(move || confirming.get()),
            move |open: bool| confirming.set(open)
        )) {
            AlertDialogContent {
                AlertDialogHeader {
                    AlertDialogTitle {"Delete this playlist?"}
                    AlertDialogDescription {
                        "It leaves your library. Spotify keeps no copy you can bring back from here."
                    }
                }
                AlertDialogFooter {
                    AlertDialogCancel {"Keep it"}
                    AlertDialogAction(
                        variant = ButtonVariant::Destructive,
                        on:click = move |_| delete(())
                    ) {"Delete"}
                }
            }
        }
    }
}

/// Writes a playlist name where the sidebar and the header read it.
fn set_name(state: crate::ui::state::AppState, id: &PlaylistId, name: &str) {
    state.playlists.update(|playlists| {
        if let Some(found) = playlists.iter_mut().find(|it| it.id.as_ref() == Some(id)) {
            found.name = name.to_owned();
        }
    });
}
