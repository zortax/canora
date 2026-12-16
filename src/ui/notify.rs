//! Short messages in the corner: what went wrong, and what a menu did out of sight.
//!
//! The queue belongs to the toaster at the root. It is kept here once the interface is up, so
//! work that finishes far from any component can still say how it went.

use std::cell::Cell;
use std::fmt::Display;

use zgui_ui::toast::{Toast, ToastKind, ToastQueue};

/// The longest error text a toast shows. Past this a reader gets the start of it.
const MOST: usize = 160;

thread_local! {
    /// The toaster's queue, once the interface has one.
    static QUEUE: Cell<Option<ToastQueue>> = const { Cell::new(None) };
}

/// Keeps the toaster's queue for every later message. Call it under the toaster.
pub fn install(queue: Option<ToastQueue>) {
    QUEUE.set(queue);
}

/// Says that `what` failed, and why.
pub fn failed(what: impl Into<String>, why: impl Display) {
    let mut why = why.to_string();
    if why.chars().count() > MOST {
        why = why.chars().take(MOST).collect::<String>() + "…";
    }
    push(Toast::new(what).description(why).kind(ToastKind::Error));
}

/// Says that something was done.
pub fn done(what: impl Into<String>) {
    push(Toast::new(what).kind(ToastKind::Success));
}

/// Shows `toast`, when there is a toaster to show it.
fn push(toast: Toast) {
    if let Some(queue) = QUEUE.get() {
        queue.push(toast);
    }
}
