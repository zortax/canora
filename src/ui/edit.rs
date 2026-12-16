//! Renaming, deleting and playing a playlist, from wherever a menu asks.
//!
//! The playlist header and the sidebar both offer these. The dialogs live once, at the shell,
//! and open when the state names a playlist, so a menu that closes, or a row that scrolls away,
//! takes nothing with it.

use zgui::prelude::*;
use zgui::reactive::{RenderEffect, RwSignal};
use zgui::{component, view};
use zgui_ui::prelude::*;

use crate::cache::ListKey;
use crate::library::Why;
use crate::models::PlaylistId;
use crate::player::PlayContext;
use crate::ui::router::Route;
use crate::ui::state::{AppState, ui};

/// The dialogs that rename and delete a playlist.
#[component]
pub fn PlaylistDialogs() -> impl IntoView {
    let app = ui();
    let state = app.state;
    let name = RwSignal::new_local(String::new());

    // Each time the rename dialog opens, it starts from the name the playlist has.
    let filling = RenderEffect::new(move |_| {
        if let Some(id) = state.renaming.get() {
            name.set(
                state
                    .known_playlist(&id)
                    .map(|it| it.name)
                    .unwrap_or_default(),
            );
        }
    });
    on_cleanup_local(move || drop(filling));

    let commit_rename = move || {
        let wanted = name.get_untracked().trim().to_owned();
        let Some(id) = state.renaming.get_untracked() else {
            return;
        };
        if wanted.is_empty() {
            return;
        }
        state.renaming.set(None);

        let app = ui();
        // Show the new name at once, and put the old one back if Spotify refuses.
        let previous = state.known_playlist(&id).map(|it| it.name);
        set_name(state, &id, &wanted);

        let services = app.services.clone();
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

    let delete = move || {
        let Some(id) = state.deleting.get_untracked() else {
            return;
        };
        state.deleting.set(None);
        let app = ui();
        let services = app.services.clone();
        let router = app.router;
        zgui::reactive::spawn_detached(async move {
            match services.api.unfollow_playlist(&id).await {
                Ok(()) => {
                    services.cache.remove_playlist(&id).await;
                    state
                        .playlists
                        .update(|playlists| playlists.retain(|it| it.id.as_ref() != Some(&id)));
                    // Leave the page of what is gone, and only that page.
                    if router.current_untracked() == Route::Playlist(id.clone()) {
                        router.go(Route::Liked);
                    }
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
        Dialog(open = Binding::controlled(
            Signal::derive_local(move || state.renaming.get().is_some()),
            move |open: bool| {
                if !open {
                    state.renaming.set(None);
                }
            }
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
            Signal::derive_local(move || state.deleting.get().is_some()),
            move |open: bool| {
                if !open {
                    state.deleting.set(None);
                }
            }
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
                        on:click = move |_| delete()
                    ) {"Delete"}
                }
            }
        }
    }
}

/// Plays a playlist from its first track, reading it first when it was never opened.
pub fn play_playlist(id: PlaylistId) {
    let app = ui();
    let services = app.services.clone();
    zgui::reactive::spawn_detached(async move {
        let key = ListKey::Playlist(id.0.clone());
        let mut tracks = services.cache.tracks(&key).await;
        if tracks.is_empty() {
            if let Err(error) = services.library.sync_playlist(id.clone(), Why::Open).await {
                tracing::warn!(%error, %id, "cannot read the playlist to play it");
                crate::ui::notify::failed("Could not play the playlist", &error);
                return;
            }
            tracks = services.cache.tracks(&key).await;
        }
        if tracks.is_empty() {
            return;
        }
        services
            .player
            .play_tracks(tracks, 0, PlayContext::Playlist(id));
    });
}

/// Writes a playlist name where the sidebar and the header read it.
fn set_name(state: AppState, id: &PlaylistId, name: &str) {
    state.playlists.update(|playlists| {
        if let Some(found) = playlists.iter_mut().find(|it| it.id.as_ref() == Some(id)) {
            found.name = name.to_owned();
        }
    });
}
