//! The wave that marks what plays, and its motion while audio runs.
//!
//! The still mark is `assets/icons/wave.svg`: one stroke that rises and falls through four peaks.
//! The moving one is the same stroke, with the four peak heights following a wave that travels
//! left to right. Its frames are worked out once and kept, so a step of the motion swaps one
//! document for another and builds nothing.
//!
//! Every moving mark reads one clock, so marks in the sidebar and in a row keep step. The clock
//! runs only while audio plays and a moving mark is on screen.

use std::cell::Cell;
use std::f32::consts::{FRAC_PI_2, TAU};
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::Duration;

use zgui::prelude::*;
use zgui::reactive::{LocalStorage, RenderEffect};
use zgui::{component, view};

use crate::ui::icons::art;
use crate::ui::state::ui;

/// How many steps one swell of the wave takes.
const FRAMES: usize = 40;

/// How long one step stands. With [`FRAMES`], a swell every 1.2 seconds.
const STEP: Duration = Duration::from_millis(30);

/// How far each peak may reach from the middle line, in the icon's 24-unit box. The two inner
/// peaks reach further, as they do in the still mark.
const REACH: [f32; 4] = [6.0, 8.0, 8.0, 6.0];

/// The least a peak keeps, so the stroke never folds flat.
const LEAST: f32 = 2.0;

/// The mark for what plays: moving while `moving` holds, the still mark otherwise.
///
/// Call it in a component's body. While `moving` holds it counts as a mark on screen, which is
/// what keeps the clock running.
pub fn use_wave(moving: Signal<bool, LocalStorage>) -> Signal<&'static str, LocalStorage> {
    let state = ui().state;
    let counted = Rc::new(Cell::new(false));
    let counting = RenderEffect::new({
        let counted = counted.clone();
        move |_| {
            let on = moving.get();
            if on != counted.get() {
                counted.set(on);
                state.waving.update(|count| {
                    *count = if on {
                        *count + 1
                    } else {
                        count.saturating_sub(1)
                    };
                });
            }
        }
    });
    on_cleanup_local(move || {
        drop(counting);
        if counted.get() {
            state
                .waving
                .update(|count| *count = count.saturating_sub(1));
        }
    });

    Signal::derive_local(move || {
        if moving.get() {
            frames()[state.wave.get() % FRAMES].as_str()
        } else {
            art::WAVE
        }
    })
}

/// The clock every moving mark reads. Mount it once.
#[component]
pub fn WaveClock() -> impl IntoView {
    let app = ui();
    let state = app.state;
    let playback = app.playback;

    // Each run starts a loop of its own and ends the one before, as the bar's tick does.
    let running = Rc::new(Cell::new(0_u64));
    let driving = RenderEffect::new(move |_| {
        let run = running.get().wrapping_add(1);
        running.set(run);
        if !playback.status.get().is_playing() || state.waving.get() == 0 {
            return;
        }
        let running = running.clone();
        spawn_local(async move {
            while running.get() == run {
                tokio::time::sleep(STEP).await;
                if running.get() != run {
                    break;
                }
                state.wave.update(|at| *at = (*at + 1) % FRAMES);
            }
        });
    });
    on_cleanup_local(move || drop(driving));

    view! {}
}

/// Every frame of the moving mark, worked out on first use.
fn frames() -> &'static [String] {
    static FRAMES_OF: OnceLock<Vec<String>> = OnceLock::new();
    FRAMES_OF.get_or_init(|| {
        (0..FRAMES)
            .map(|at| frame(at as f32 / FRAMES as f32))
            .collect()
    })
}

/// The mark at `phase`, from 0 to 1 through one swell.
///
/// The path is the still mark's: a cap at each end, and between them four strokes that turn
/// over a half circle at each peak. Only the peaks' heights change.
fn frame(phase: f32) -> String {
    format!(
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" "#,
            r#"fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" "#,
            r#"stroke-linejoin="round"><path d="M2 13a2 2 0 0 0 2-2V{:.2}a2 2 0 0 1 4 0"#,
            r#"V{:.2}a2 2 0 0 0 4 0V{:.2}a2 2 0 0 1 4 0V{:.2}a2 2 0 0 0 4 0V13a2 2 0 0 1 2-2"/></svg>"#
        ),
        12.0 - height(phase, 0),
        12.0 + height(phase, 1),
        12.0 - height(phase, 2),
        12.0 + height(phase, 3),
    )
}

/// How far `peak` reaches from the middle line at `phase`. Each peak runs a quarter swell behind
/// the one before it, which is what moves the wave to the right.
fn height(phase: f32, peak: usize) -> f32 {
    let swing = (TAU * phase - peak as f32 * FRAC_PI_2).sin();
    LEAST + (REACH[peak] - LEAST) * (0.5 + 0.5 * swing)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every peak stays inside the icon's box, caps included, and never folds flat.
    #[test]
    fn peaks_stay_in_the_box() {
        for at in 0..FRAMES {
            let phase = at as f32 / FRAMES as f32;
            for peak in 0..4 {
                let reach = height(phase, peak);
                assert!((LEAST..=8.0).contains(&reach), "{reach}");
            }
        }
        assert_eq!(frames().len(), FRAMES);
    }
}
