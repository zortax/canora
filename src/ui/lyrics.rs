//! The lyrics strip: the words of what plays, beside the page, following the song.
//!
//! The line being sung is lit, and the words fill in as they are sung, like a progress bar run
//! through the text. Spotify times lines only, so where the singing is inside a line is an
//! estimate: most of the time to the next line is shared out over the line's letters. A line
//! followed by an instrumental stretch is given the time its length suggests instead.
//!
//! The strip asks Spotify only while it is open, for what plays and for what plays next.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use zgui::prelude::*;
use zgui::reactive::{LocalStorage, RenderEffect, RwSignal, Selector, StoredValue};
use zgui::view::{FrameHandle, TimeoutHandle};
use zgui::{component, view};
use zgui_ui::prelude::*;

use crate::models::{LyricLine, Lyrics, TrackId};
use crate::player::state::PlaybackStore;
use crate::ui::Erase;
use crate::ui::icons::{IconProps, IconSize, art};
use crate::ui::router::Route;
use crate::ui::state::ui;

/// The narrowest the strip may be, in CSS pixels.
const LEAST_WIDTH: f32 = 260.0;
/// The widest the strip may be.
const MOST_WIDTH: f32 = 640.0;
/// How much of the page has to stay beside the strip. A window too narrow for both gives the
/// whole page to the lyrics while they are open.
const PAGE_LEAST: f32 = 440.0;
/// The sidebar's width, as the sheet sets it.
const SIDE_WIDTH: f32 = 210.0;

/// How long one letter takes to sing, for a line whose own length has to say how long it lasts.
const PER_LETTER: u32 = 140;
/// The least time any line is given.
const LEAST_LINE: u32 = 1_500;
/// How much of the time to the next line the singing takes: a breath is left before it.
const SUNG_SHARE: f32 = 0.9;
/// How many times longer than a line's length suggests the wait for the next one has to be before
/// it reads as an instrumental stretch.
const STRETCH: u32 = 3;

/// How long the strip leaves the scrolling to someone who scrolled it, before it follows the song
/// again.
const HANDS_OFF: Duration = Duration::from_secs(4);
/// The farthest the current line may move, in lines, and still be scrolled to smoothly. A seek
/// that jumps farther arrives at once.
const GLIDE_LINES: usize = 4;

/// Whether the strip is open, and how wide. Kept with the settings.
#[derive(Clone, Copy)]
pub struct LyricsPrefs {
    /// Whether the strip is open.
    pub open: RwSignal<bool, LocalStorage>,
    /// How wide it is, in CSS pixels.
    pub width: RwSignal<u32, LocalStorage>,
    /// Counts the times the strip was given a new width. Not kept.
    pub resized: RwSignal<u64, LocalStorage>,
}

/// The strip's settings, as the root provides them.
pub fn prefs() -> LyricsPrefs {
    use_local_context::<LyricsPrefs>().expect("the lyrics settings are provided at the root")
}

/// Whether the strip is open and the window too narrow to show the page beside it, so the strip
/// takes the page's place.
pub fn takes_page() -> Signal<bool, LocalStorage> {
    let prefs = prefs();
    let size = use_window().size();
    Signal::derive_local(move || prefs.open.get() && room(size.get().width.0) < LEAST_WIDTH)
}

/// How wide the strip may be in a window `window` wide.
fn room(window: f32) -> f32 {
    (window - SIDE_WIDTH - PAGE_LEAST).min(MOST_WIDTH)
}

// -- where the singing is ---------------------------------------------------------------------

/// The line being sung at `ms`: the last one that has started. `None` before the first.
pub fn line_at(lines: &[LyricLine], ms: u32) -> Option<usize> {
    lines
        .partition_point(|line| line.start_ms <= ms)
        .checked_sub(1)
}

/// How long line `index` is sung for, as well as it can be told: most of the time to the next
/// line, unless what follows is an instrumental stretch, when its length decides.
fn sung_for(lines: &[LyricLine], index: usize) -> u32 {
    let start = lines[index].start_ms;
    let next = lines.get(index + 1);
    let until_next = next.map_or(u32::MAX, |next| next.start_ms.saturating_sub(start));
    let letters = lines[index]
        .words
        .chars()
        .filter(|it| !it.is_whitespace())
        .count();
    let guess = u32::try_from(letters)
        .unwrap_or(u32::MAX)
        .saturating_mul(PER_LETTER)
        .max(LEAST_LINE);
    let stretch = next.is_none_or(LyricLine::is_gap) || until_next > guess.saturating_mul(STRETCH);
    if stretch {
        until_next.min(guess).max(1)
    } else {
        ((until_next as f32 * SUNG_SHARE) as u32).max(1)
    }
}

/// The pieces a line fills by, and whether a space comes before each. Words are pieces; in a
/// script written without spaces each character is one, so a long line still wraps and fills.
pub fn pieces(words: &str) -> Vec<(String, bool)> {
    let mut pieces = Vec::new();
    for word in words.split_whitespace() {
        let mut spaced = !pieces.is_empty();
        let mut run = String::new();
        for letter in word.chars() {
            if unspaced(letter) {
                if !run.is_empty() {
                    pieces.push((std::mem::take(&mut run), spaced));
                    spaced = false;
                }
                pieces.push((letter.to_string(), spaced));
                spaced = false;
            } else {
                run.push(letter);
            }
        }
        if !run.is_empty() {
            pieces.push((run, spaced));
        }
    }
    pieces
}

/// Whether `letter` belongs to a script written without spaces between words.
fn unspaced(letter: char) -> bool {
    matches!(u32::from(letter),
        0x3040..=0x30FF // kana
        | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF // han
        | 0xAC00..=0xD7AF // hangul syllables
        | 0x0E00..=0x0E7F // thai
        | 0x3000..=0x303F | 0xFF00..=0xFFEF) // their punctuation and full widths
}

/// How far the singing has got through line `index` at `ms`: every word before the first number
/// is sung, and the second is how much of that word is. All words sung reads as their count.
pub fn fill_at(lines: &[LyricLine], index: usize, ms: u32) -> (usize, f32) {
    let line = &lines[index];
    let words: Vec<usize> = pieces(&line.words)
        .iter()
        .map(|(it, _)| it.chars().count())
        .collect();
    let total: usize = words.iter().sum();
    if total == 0 {
        return (0, 0.0);
    }
    let elapsed = ms.saturating_sub(line.start_ms) as f32;
    let through = (elapsed / sung_for(lines, index) as f32).clamp(0.0, 1.0);
    let target = through * total as f32;
    let mut before = 0.0;
    for (at, letters) in words.iter().enumerate() {
        let letters = *letters as f32;
        if target < before + letters {
            return (at, (target - before) / letters);
        }
        before += letters;
    }
    (words.len(), 0.0)
}

/// How long until the lit line or the fill next changes, or `None` while a fill is running and
/// every frame counts.
fn next_change(lines: &[LyricLine], ms: u32) -> Option<u32> {
    let now = line_at(lines, ms);
    if let Some(index) = now {
        let line = &lines[index];
        if !line.is_gap() && ms < line.start_ms.saturating_add(sung_for(lines, index)) {
            return None;
        }
    }
    let next = now.map_or(0, |it| it + 1);
    Some(
        lines
            .get(next)
            .map_or(1_000, |it| it.start_ms.saturating_sub(ms))
            .clamp(1, 1_000),
    )
}

// -- the clock --------------------------------------------------------------------------------

/// What wakes the clock next.
enum Pending {
    None,
    // Held for their drop, which cancels them.
    Frame(#[allow(dead_code)] FrameHandle),
    Timeout(#[allow(dead_code)] TimeoutHandle),
}

/// Where the track is, in milliseconds, written every frame while a line fills and otherwise
/// only when the next line is due. Paused, it stands still and wakes nothing.
#[derive(Clone)]
struct Clock {
    ms: RwSignal<u32, LocalStorage>,
    timers: Timers,
    playback: PlaybackStore,
    lyrics: StoredValue<Rc<Lyrics>, LocalStorage>,
    pending: Rc<RefCell<Pending>>,
}

impl Clock {
    /// Where the track is now, read without subscribing.
    fn now(&self) -> u32 {
        let (position, at) = self.playback.anchor.get_untracked();
        let position = if self.playback.status.get_untracked().is_playing() {
            position + at.elapsed()
        } else {
            position
        };
        u32::try_from(position.as_millis()).unwrap_or(u32::MAX)
    }

    /// Writes the time and arranges the next wake.
    fn pump(&self) {
        let ms = self.now();
        if self.ms.try_set(ms).is_some() {
            // The strip closed: nothing to write to, nothing to wake.
            return;
        }
        let pending = if self.playback.status.get_untracked().is_playing() {
            let me = self.clone();
            match self.lyrics.with_value(|it| next_change(&it.lines, ms)) {
                None => Pending::Frame(self.timers.request_frame(move |_| me.pump())),
                Some(wait) => Pending::Timeout(
                    self.timers
                        .set_timeout(Duration::from_millis(u64::from(wait)), move || me.pump()),
                ),
            }
        } else {
            Pending::None
        };
        *self.pending.borrow_mut() = pending;
    }
}

/// Starts the clock for `lyrics`, for as long as the calling view lives.
fn use_clock(lyrics: StoredValue<Rc<Lyrics>, LocalStorage>) -> RwSignal<u32, LocalStorage> {
    let playback = ui().playback;
    let ms = RwSignal::new_local(0);
    let Some(timers) = Timers::current() else {
        return ms;
    };
    let clock = Clock {
        ms,
        timers,
        playback,
        lyrics,
        pending: Rc::new(RefCell::new(Pending::None)),
    };
    // Every report from the engine, a pause, a play and a seek set the time again from scratch.
    let pumping = RenderEffect::new({
        let clock = clock.clone();
        move |_| {
            let _ = playback.status.get();
            let _ = playback.anchor.get();
            clock.pump();
        }
    });
    on_cleanup_local(move || {
        drop(pumping);
        // The pending wake holds the clock; letting it go ends the loop.
        *clock.pending.borrow_mut() = Pending::None;
    });
    ms
}

// -- the strip --------------------------------------------------------------------------------

/// The button on the bar that opens and closes the strip.
#[component]
pub fn LyricsButton() -> impl IntoView {
    let prefs = prefs();
    view! {
        Button(
            variant = ButtonVariant::Ghost,
            size = ButtonSize::IconSm,
            class = "bar__mode",
            class:bar__mode-on = move || prefs.open.get(),
            on:click = move |_| prefs.open.update(|it| *it = !*it)
        ) {
            Icon(svg = art::LYRICS, size = IconSize::Sm, label = "Lyrics")
        }
    }
}

/// The strip, while it is open.
#[component]
pub fn LyricsStrip() -> impl IntoView {
    let prefs = prefs();
    let size = use_window().size();
    let whole = takes_page();
    // The width while the edge is dragged, kept apart so the settings are written once, on
    // release.
    let dragged = RwSignal::new_local(Option::<f32>::None);
    let pressed = RwSignal::new_local(Option::<(f32, f32)>::None);
    let width = Signal::derive_local(move || {
        let wanted = dragged.get().unwrap_or(prefs.width.get() as f32);
        wanted.clamp(LEAST_WIDTH, room(size.get().width.0).max(LEAST_WIDTH))
    });
    // Over the page, the lyrics would hide wherever the sidebar or the search field went. Going
    // somewhere closes them, so the place gone to shows.
    let router = ui().router;
    let leaving = RenderEffect::new(move |was: Option<Route>| {
        let now = router.current();
        if was.is_some_and(|was| was != now) && whole.get_untracked() {
            prefs.open.set(false);
        }
        now
    });
    on_cleanup_local(move || drop(leaving));
    let release = move || {
        if dragged.get_untracked().is_some() {
            prefs.width.set(width.get_untracked().round() as u32);
            prefs.resized.update(|it| *it += 1);
        }
        dragged.set(None);
        pressed.set(None);
    };

    view! {
        {move || if prefs.open.get() {
            view! {
                column(
                    class = "lyr",
                    class:lyr-whole = whole,
                    style:width = move || (!whole.get()).then(|| format!("{}px", width.get()))
                ) {
                    box(
                        class = "lyr__grip",
                        class:lyr__grip-on = move || pressed.get().is_some(),
                        on:pointer_down = move |ev| {
                            ev.capture_pointer();
                            pressed.set(Some((ev.position.x.0, width.get_untracked())));
                        },
                        on:pointer_move = move |ev| {
                            if let Some((from, was)) = pressed.get_untracked() {
                                // The strip's left edge is the one held: moving left widens it.
                                dragged.set(Some(was - (ev.position.x.0 - from)));
                            }
                        },
                        on:pointer_up = move |ev| {
                            release();
                            ev.release_pointer();
                        },
                        on:pointer_cancel = move |ev| {
                            release();
                            ev.release_pointer();
                        }
                    ) {
                        box(class = "lyr__grip-line") {}
                    }
                    LyricsPane()
                }
            }
            .any()
        } else {
            ().any()
        }}
    }
}

/// What the strip shows.
#[derive(Clone)]
enum Shown {
    /// Nothing plays.
    Idle,
    /// The lyrics are on their way.
    Waiting,
    /// Spotify has none for this track.
    Missing,
    /// They did not arrive.
    Failed(String),
    /// Here they are.
    Found(Rc<Lyrics>),
}

/// The strip's heading and body.
#[component]
fn LyricsPane() -> impl IntoView {
    let app = ui();
    let playback = app.playback;
    let prefs = prefs();
    let track = Memo::new(move |_| playback.current_id());
    let shown = RwSignal::new_local(Shown::Idle);
    // Bumped by "Try again".
    let again = RwSignal::new_local(0_u64);

    let library = app.services.library.clone();
    let reading = RenderEffect::new(move |_| {
        let _ = again.get();
        let Some(id) = track.get() else {
            shown.set(Shown::Idle);
            return;
        };
        shown.set(Shown::Waiting);
        let library = library.clone();
        zgui::reactive::spawn_detached(async move {
            let result = library.lyrics(&id).await;
            // A reply for a track that has since been left is not shown.
            if track.try_get_untracked().flatten().as_ref() != Some(&id) {
                return;
            }
            let _ = shown.try_set(match result {
                Ok(Some(lyrics)) => Shown::Found(Rc::new(lyrics)),
                Ok(None) => Shown::Missing,
                Err(error) => Shown::Failed(error),
            });
            // What plays next, read ahead so its lyrics are there when it starts.
            let next: Option<TrackId> = playback
                .upcoming
                .try_with_untracked(|it| it.first().map(|track| track.id.clone()))
                .flatten();
            if let Some(next) = next {
                let _ = library.lyrics(&next).await;
            }
        });
    });
    on_cleanup_local(move || drop(reading));

    view! {
        column(class = "lyr__pane") {
            row(class = "lyr__head") {
                text(class = "lyr__title") {"Lyrics"}
                Button(
                    variant = ButtonVariant::Ghost,
                    size = ButtonSize::IconXs,
                    on:click = move |_| prefs.open.set(false)
                ) {
                    Icon(svg = art::WINDOW_CLOSE, size = IconSize::Xs, label = "Close the lyrics")
                }
            }
            {move || body(shown.get(), again)}
        }
    }
}

/// The body for what is shown.
fn body(shown: Shown, again: RwSignal<u64, LocalStorage>) -> AnyView {
    match shown {
        Shown::Idle => view! {
            Empty(class = "lyr__empty") {
                EmptyTitle {"Nothing is playing"}
                EmptyDescription {"Play a song to see its lyrics here."}
            }
        }
        .any(),
        Shown::Waiting => view! {
            column(class = "lyr__wait") {
                Skeleton(class = "lyr__wait-row lyr__wait-long")
                Skeleton(class = "lyr__wait-row")
                Skeleton(class = "lyr__wait-row lyr__wait-long")
                Skeleton(class = "lyr__wait-row lyr__wait-short")
                Skeleton(class = "lyr__wait-row")
            }
        }
        .any(),
        Shown::Missing => view! {
            Empty(class = "lyr__empty") {
                EmptyTitle {"No lyrics for this song"}
                EmptyDescription {"Spotify has no lyrics for it."}
            }
        }
        .any(),
        Shown::Failed(why) => view! {
            Empty(class = "lyr__empty") {
                EmptyTitle {"The lyrics did not load"}
                EmptyDescription {{why}}
                Button(
                    variant = ButtonVariant::Outline,
                    size = ButtonSize::Sm,
                    on:click = move |_| again.update(|it| *it += 1)
                ) {"Try again"}
            }
        }
        .any(),
        Shown::Found(lyrics) => sheet(lyrics),
    }
}

/// The lines, lit and filled as they are sung, and kept in view.
fn sheet(lyrics: Rc<Lyrics>) -> AnyView {
    let app = ui();
    let synced = lyrics.synced;
    let provider = lyrics.provider.clone();
    let count = lyrics.lines.len();
    let stored = StoredValue::new_local(lyrics.clone());

    // Unsynced lyrics have no time to follow, and nothing runs for them.
    let (line_now, spot) = if synced {
        let ms = use_clock(stored);
        let line_now = Memo::new(move |_| {
            let ms = ms.get();
            stored.with_value(|it| line_at(&it.lines, ms))
        });
        let spot = Memo::new(move |_| {
            let ms = ms.get();
            match line_now.get() {
                Some(index) => stored.with_value(|it| fill_at(&it.lines, index, ms)),
                None => (0, 0.0),
            }
        });
        (Some(line_now), Some(spot))
    } else {
        (None, None)
    };
    // One answer for every line's "am I the one", so a new line wakes two lines, not all.
    let lit = line_now.map(|line_now| Selector::new(move || line_now.get()));

    let nodes: Vec<NodeRef> = (0..count).map(|_| NodeRef::new()).collect();
    let scroller = NodeRef::new();
    // When someone last scrolled the strip themselves.
    let touched = Rc::new(Cell::new(Option::<Instant>::None));

    if let Some(line_now) = line_now {
        let nodes = nodes.clone();
        let touched = touched.clone();
        let resized = prefs().resized;
        let following = RenderEffect::new(move |was: Option<(Option<usize>, u64)>| {
            let now = (line_now.get(), resized.get());
            let first = was.is_none();
            let (was, sized) = was.unzip();
            let was = was.flatten();
            // A new width wraps the lines anew, and the lit one drifts off the middle.
            let rewrapped = sized.is_some_and(|it| it != now.1);
            if !first && was == now.0 && !rewrapped {
                return now;
            }
            if touched.get().is_some_and(|at| at.elapsed() < HANDS_OFF) {
                return now;
            }
            let now_line = now.0;
            // Before the first line, the first one is what to look at.
            let target = now_line.unwrap_or(0);
            let far = was.unwrap_or(0).abs_diff(target) > GLIDE_LINES;
            let behaviour = if first || far {
                ScrollBehavior::Instant
            } else {
                ScrollBehavior::Smooth
            };
            if let Some(node) = nodes.get(target) {
                node.scroll_to(ScrollTarget::IntoViewCenter, behaviour);
            }
            now
        });
        on_cleanup_local(move || drop(following));
    }

    let rows = lyrics
        .lines
        .iter()
        .enumerate()
        .map(|(index, line)| {
            let on = Signal::derive_local({
                let lit = lit.clone();
                move || lit.as_ref().is_some_and(|it| it.is_selected(&Some(index)))
            });
            let words = if line.is_gap() {
                view! { text(class = "lyr__gap") {"\u{266a}"} }.any()
            } else {
                words(line, on, spot)
            };
            let start = Duration::from_millis(u64::from(line.start_ms));
            let player = app.services.player.clone();
            let touched = touched.clone();
            view! {
                control(
                    class = "lyr__line",
                    class:lyr__line-on = on,
                    class:lyr__line-timed = synced,
                    node_ref = nodes[index],
                    on:click = move |_| {
                        if synced {
                            // Asked for a line: follow the song again from there.
                            touched.set(None);
                            player.seek(start);
                        }
                    }
                ) {
                    {words}
                }
            }
            .any()
        })
        .collect::<Vec<_>>();

    let hands = touched.clone();
    let wheel = move |_: &mut EventCx<'_, events::Wheel>| hands.set(Some(Instant::now()));
    view! {
        scroll(class = "lyr__scroll", node_ref = scroller, on:wheel = wheel) {
            column(class = "lyr__lines", class:lyr__lines-plain = !synced) {
                {(!synced).then(|| view! {
                    text(class = "lyr__note") {"These lyrics are not timed to the song."}
                })}
                {rows}
                {(!provider.is_empty()).then(|| view! {
                    text(class = "lyr__credit") {{format!("Lyrics provided by {provider}")}}
                })}
            }
        }
    }
    .any()
}

/// One line's words, each one filled as far as it is sung while the line is lit.
fn words(
    line: &LyricLine,
    on: Signal<bool, LocalStorage>,
    spot: Option<Memo<(usize, f32)>>,
) -> AnyView {
    let words = pieces(&line.words)
        .into_iter()
        .enumerate()
        .map(|(at, (word, spaced))| {
            let ink = word.clone();
            let fill = move || {
                let Some(spot) = spot else {
                    return ().any();
                };
                if !on.get() {
                    return ().any();
                }
                let word = word.clone();
                view! {
                    box(
                        class = "lyr__fill",
                        style:width = move || {
                            let (sung, part) = spot.get();
                            let share = if at < sung {
                                1.0
                            } else if at == sung {
                                part
                            } else {
                                0.0
                            };
                            Some(format!("{:.2}%", share * 100.0))
                        }
                    ) {
                        text(class = "lyr__fill-ink") {{word}}
                    }
                }
                .any()
            };
            view! {
                box(class = "lyr__word", class:lyr__word-spaced = spaced) {
                    text(class = "lyr__ink") {{ink}}
                    {fill}
                }
            }
            .any()
        })
        .collect::<Vec<_>>();
    view! { row(class = "lyr__words") {{words}} }.any()
}

#[cfg(test)]
mod tests {
    use super::{fill_at, line_at, next_change, pieces};
    use crate::models::LyricLine;

    fn lines() -> Vec<LyricLine> {
        [
            (1_000, "one two three"),
            (4_000, "four"),
            (6_000, "\u{266a}"),
            (30_000, "last"),
        ]
        .into_iter()
        .map(|(start_ms, words)| LyricLine {
            start_ms,
            words: words.to_owned(),
        })
        .collect()
    }

    #[test]
    fn finds_the_line_and_fills_it_by_letters() {
        let lines = lines();
        assert_eq!(line_at(&lines, 500), None);
        assert_eq!(line_at(&lines, 1_000), Some(0));
        assert_eq!(line_at(&lines, 31_000), Some(3));
        // "onetwothree" is 11 letters over 2.7 of the 3 seconds to the next line.
        assert_eq!(fill_at(&lines, 0, 1_000), (0, 0.0));
        assert_eq!(fill_at(&lines, 0, 3_800).0, 3);
        let (word, part) = fill_at(&lines, 0, 2_200);
        assert_eq!(word, 1);
        assert!(part > 0.0 && part < 1.0);
    }

    #[test]
    fn a_line_before_a_long_gap_is_given_its_length_not_the_gap() {
        let lines = lines();
        // "last" has nothing after it, and is given the least time a line is: 1.5 seconds.
        assert_eq!(fill_at(&lines, 3, 31_000).0, 0);
        assert_eq!(fill_at(&lines, 3, 31_500).0, 1);
        // Mid-fill the clock runs every frame; in the stretch it waits for the next line.
        assert_eq!(next_change(&lines, 2_000), None);
        // "four" is followed by the stretch, so it is given its own length, not 2 seconds' share.
        assert_eq!(next_change(&lines, 5_600), Some(400));
        assert_eq!(next_change(&lines, 29_500), Some(500));
    }

    #[test]
    fn a_line_without_spaces_fills_by_characters() {
        let got = pieces("君の名は Mitsuha");
        let words: Vec<&str> = got.iter().map(|(it, _)| it.as_str()).collect();
        assert_eq!(words, ["君", "の", "名", "は", "Mitsuha"]);
        assert_eq!(got.iter().filter(|(_, spaced)| *spaced).count(), 1);
    }
}
