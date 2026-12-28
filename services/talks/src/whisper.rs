//! [`Whisper`]: whisper.cpp on a ggml model file, on the processor.

use std::path::Path;

use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

use crate::engine::{Engine, EngineError, Segment, is_non_speech};
use crate::sound::SAMPLE_RATE;

/// whisper.cpp gives no words for less than a second of sound, so shorter sound gets silence
/// after it, up to this many samples.
const FEWEST: usize = SAMPLE_RATE * 11 / 10;

pub struct Whisper {
    context: WhisperContext,
    threads: i32,
}

fn failed(e: whisper_rs::WhisperError) -> EngineError {
    EngineError(format!("whisper.cpp: {e}"))
}

impl Whisper {
    /// Loads the model. It takes a fraction of a second for a file that is on a local disk.
    pub fn load(model: &Path, threads: usize) -> Result<Self, EngineError> {
        // whisper.cpp writes to stderr by default. These send it to `log` and `tracing`, which
        // nothing here turns on, so a talk never ends up in a log.
        whisper_rs::install_logging_hooks();
        let mut params = WhisperContextParameters::default();
        params.use_gpu(false);
        let context = WhisperContext::new_with_params(model, params).map_err(|e| {
            EngineError(format!(
                "the model {} can't be loaded: {e}",
                model.display()
            ))
        })?;
        Ok(Self {
            context,
            threads: i32::try_from(threads.max(1)).unwrap_or(1),
        })
    }
}

impl Engine for Whisper {
    fn hear(&self, samples: &[f32]) -> Result<Vec<Segment>, EngineError> {
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_n_threads(self.threads);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);
        // Each half minute is heard fresh. With the words before it as a hint, one mishearing can
        // repeat to the end of the window.
        params.set_no_context(true);
        params.set_language(Some(if self.context.is_multilingual() {
            "auto"
        } else {
            "en"
        }));
        let mut state = self.context.create_state().map_err(failed)?;
        if samples.len() < FEWEST {
            let mut padded = samples.to_vec();
            padded.resize(FEWEST, 0.0);
            state.full(params, &padded).map_err(failed)?;
        } else {
            state.full(params, samples).map_err(failed)?;
        }
        let mut heard = Vec::new();
        for segment in state.as_iter() {
            let text = segment.to_str_lossy().map_err(failed)?.trim().to_owned();
            if is_non_speech(&text) {
                continue;
            }
            // whisper.cpp counts in hundredths of a second.
            let ms = |t: i64| u64::try_from(t).unwrap_or(0) * 10;
            heard.push(Segment {
                start_ms: ms(segment.start_timestamp()),
                end_ms: ms(segment.end_timestamp()),
                text,
            });
        }
        Ok(heard)
    }
}
