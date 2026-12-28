//! Where a long talk is cut. A cut in the middle of a word loses the word on both sides, so each
//! window ends at the quietest moment of its last seconds. Plain arithmetic: the same sound from
//! the same start is always cut in the same places, which is what lets a stopped talk go on from
//! its last finished part.

use crate::sound::{SAMPLES_PER_MS, samples_in};
use std::time::Duration;

/// How much sound is heard at once.
pub const WINDOW: Duration = Duration::from_secs(120);

/// How far before the end of a window a quiet moment is looked for.
const LOOK_BACK: Duration = Duration::from_secs(15);

/// A last window shorter than this is joined to the one before it, so the model is never given a
/// scrap.
const SCRAP: Duration = Duration::from_secs(24);

/// The pause a cut is put in the middle of.
const PAUSE: Duration = Duration::from_millis(300);

/// How much sound has to be at hand before [`next_cut`] can cut (or the end of the talk).
pub fn needed() -> usize {
    samples_in(WINDOW + SCRAP)
}

/// How many of `samples` make the next window. `ended`: there is no sound after them.
pub fn next_cut(samples: &[f32], ended: bool) -> usize {
    if ended && samples.len() <= needed() {
        return samples.len();
    }
    let end = samples_in(WINDOW).min(samples.len());
    let from = end.saturating_sub(samples_in(LOOK_BACK));
    from + quietest(&samples[from..end])
}

/// The middle of the quietest pause-long stretch, on a whole millisecond. The latest one wins a
/// tie, so silence does not shorten the window.
fn quietest(samples: &[f32]) -> usize {
    let step = samples_in(Duration::from_millis(20));
    let steps_in_pause = samples_in(PAUSE) / step;
    let energy: Vec<f32> = samples
        .chunks_exact(step)
        .map(|c| c.iter().map(|s| s * s).sum())
        .collect();
    if energy.len() < steps_in_pause {
        return samples.len();
    }
    let at = energy
        .windows(steps_in_pause)
        .map(|w| w.iter().sum::<f32>())
        .enumerate()
        .fold(
            (0, f32::INFINITY),
            |best, (i, e)| {
                if e <= best.1 { (i, e) } else { best }
            },
        )
        .0;
    let middle = at * step + samples_in(PAUSE) / 2;
    middle - middle % SAMPLES_PER_MS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seconds(s: f32) -> usize {
        (s * 16_000.0) as usize
    }

    /// A loud tone of `len` samples, silent in `quiet`.
    fn talk(len: usize, quiet: std::ops::Range<usize>) -> Vec<f32> {
        (0..len)
            .map(|i| {
                if quiet.contains(&i) {
                    0.0
                } else {
                    (i as f32 * 0.1).sin() * 0.5
                }
            })
            .collect()
    }

    #[test]
    fn a_long_talk_is_cut_inside_the_pause() {
        let pause = seconds(110.0)..seconds(110.5);
        let cut = next_cut(&talk(needed(), pause.clone()), false);
        assert!(pause.contains(&cut), "{cut}");
        assert_eq!(cut % SAMPLES_PER_MS, 0);
        // A pause too early to matter is not used: the window would be short for nothing.
        let cut = next_cut(&talk(needed(), seconds(60.0)..seconds(61.0)), false);
        assert!((seconds(105.0)..=seconds(120.0)).contains(&cut), "{cut}");
    }

    #[test]
    fn silence_does_not_shorten_the_window() {
        let cut = next_cut(&vec![0.0; needed()], false);
        assert!(cut > seconds(119.0), "{cut}");
    }

    #[test]
    fn the_end_of_a_talk_is_not_left_as_a_scrap() {
        assert_eq!(next_cut(&[0.1; 100], true), 100);
        assert_eq!(next_cut(&vec![0.1; seconds(140.0)], true), seconds(140.0));
        assert!(next_cut(&vec![0.1; seconds(145.0)], true) <= seconds(120.0));
        assert_eq!(next_cut(&[], true), 0);
    }
}
