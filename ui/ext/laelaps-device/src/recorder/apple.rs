//! The microphone of a Mac and an iPhone: one `AVAudioRecorder`, which writes the file by itself. On an
//! iPhone the recording goes on with the screen off and behind another app (the app's `audio` background
//! mode), and waits while a call has the microphone.
//!
//! The recorder is used on the main thread only, where [`NOW`] keeps it.

use std::{cell::RefCell, path::PathBuf};

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::{
    AnyThread,
    rc::Retained,
    runtime::{AnyObject, Bool},
};
use objc2_avf_audio::{
    AVAudioQuality, AVAudioRecorder, AVEncoderAudioQualityKey, AVEncoderBitRateKey, AVFormatIDKey,
    AVNumberOfChannelsKey, AVSampleRateKey,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString, NSURL};
use tokio::sync::oneshot;

use super::Look;

/// `kAudioFormatMPEG4AAC`.
const AAC: u32 = u32::from_be_bytes(*b"aac ");
/// Speech, one channel: about 22 MB an hour.
const BITS: i32 = 48_000;
const RATE: f64 = 44_100.0;

struct Recording {
    id: String,
    recorder: Retained<AVAudioRecorder>,
    /// Another app, or a call, has the microphone: it goes on after.
    held: bool,
    /// How long it was when it ended.
    ended: Option<f64>,
    why: Option<&'static str>,
}

thread_local! {
    static NOW: RefCell<Option<Recording>> = const { RefCell::new(None) };
}

/// What `work` answers on the main thread.
async fn on_main<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (answer, answered) = oneshot::channel();
    DispatchQueue::main().exec_async(move || {
        let _ = answer.send(work());
    });
    answered.await.ok()
}

pub(super) fn available() -> bool {
    true
}

pub(super) async fn start(id: String, path: PathBuf) -> Result<(), String> {
    if !allowed().await {
        return Err("denied".to_owned());
    }
    on_main(move || begin(id, &path))
        .await
        .unwrap_or(Err("failed"))
        .map_err(str::to_owned)
}

/// Asks the person, the first time. After that the system answers by itself.
async fn allowed() -> bool {
    let (answer, answered) = oneshot::channel();
    DispatchQueue::main().exec_async(move || {
        let answer = std::sync::Mutex::new(Some(answer));
        let heard = RcBlock::new(move |yes: Bool| {
            if let Some(answer) = answer.lock().ok().and_then(|mut answer| answer.take()) {
                let _ = answer.send(yes.as_bool());
            }
        });
        ask(&heard);
    });
    answered.await.unwrap_or(false)
}

#[cfg(target_os = "macos")]
fn ask(heard: &RcBlock<dyn Fn(Bool)>) {
    // SAFETY: the system copies the block and calls it once, on any thread.
    unsafe {
        objc2_avf_audio::AVAudioApplication::requestRecordPermissionWithCompletionHandler(heard)
    };
}

#[cfg(not(target_os = "macos"))]
#[allow(deprecated)]
fn ask(heard: &RcBlock<dyn Fn(Bool)>) {
    // The one iOS 15 and 16 have too.
    // SAFETY: the system copies the block and calls it once, on any thread.
    unsafe { objc2_avf_audio::AVAudioSession::sharedInstance().requestRecordPermission(heard) };
}

fn begin(id: String, path: &std::path::Path) -> Result<(), &'static str> {
    NOW.with_borrow_mut(|now| {
        if now.as_ref().is_some_and(|other| other.ended.is_none()) {
            return Err("busy");
        }
        session::open()?;
        let url = NSURL::fileURLWithPath(&NSString::from_str(path.to_str().ok_or("failed")?));
        // SAFETY: constants of AVFAudio.
        let keys = unsafe {
            [
                AVFormatIDKey,
                AVSampleRateKey,
                AVNumberOfChannelsKey,
                AVEncoderBitRateKey,
                AVEncoderAudioQualityKey,
            ]
            .map(|key| key.ok_or("failed"))
        };
        let keys = [keys[0]?, keys[1]?, keys[2]?, keys[3]?, keys[4]?];
        let values = [
            NSNumber::new_u32(AAC),
            NSNumber::new_f64(RATE),
            NSNumber::new_i32(1),
            NSNumber::new_i32(BITS),
            NSNumber::new_isize(AVAudioQuality::High.0),
        ];
        let settings = NSDictionary::from_slices(
            &keys,
            &values.each_ref().map(|value| -> &AnyObject { value }),
        );
        // SAFETY: the keys and the types of their values are the ones the recorder takes.
        let recorder = unsafe {
            AVAudioRecorder::initWithURL_settings_error(AVAudioRecorder::alloc(), &url, &settings)
        };
        let recorder = recorder.map_err(|_| "failed")?;
        // SAFETY: on the main thread, as everywhere here.
        unsafe {
            recorder.setMeteringEnabled(true);
            if !recorder.record() {
                session::close();
                return Err("none");
            }
        }
        *now = Some(Recording {
            id,
            recorder,
            held: false,
            ended: None,
            why: None,
        });
        Ok(())
    })
}

/// Does `work` with recording `id`, on the main thread.
fn with<T>(id: &str, work: impl FnOnce(&mut Recording) -> T) -> Option<T> {
    NOW.with_borrow_mut(|now| now.as_mut().filter(|now| now.id == id).map(work))
}

pub(super) async fn look(id: String) -> Option<Look> {
    on_main(move || {
        with(&id, |now| {
            // SAFETY: on the main thread.
            let (recording, seconds) =
                unsafe { (now.recorder.isRecording(), now.recorder.currentTime()) };
            if now.ended.is_none() && !recording && !now.held {
                finish(now, Some("interrupted"));
            }
            // SAFETY: on the main thread; it has one channel.
            let level = if recording {
                unsafe {
                    now.recorder.updateMeters();
                    10f64
                        .powf(f64::from(now.recorder.peakPowerForChannel(0)) / 20.0)
                        .min(1.0)
                }
            } else {
                0.0
            };
            Look {
                size: 0.0,
                seconds: now.ended.unwrap_or(seconds),
                level,
                quiet: now.held,
                ended: now.ended.is_some(),
                why: now.why.map(str::to_owned),
            }
        })
    })
    .await
    .flatten()
}

fn finish(now: &mut Recording, why: Option<&'static str>) {
    if now.ended.is_some() {
        return;
    }
    // SAFETY: on the main thread. `stop` writes what is left and closes the file before it returns;
    // `currentTime` is 0 after it.
    unsafe {
        now.ended = Some(now.recorder.currentTime());
        now.recorder.stop();
    }
    now.why = why;
    session::close();
}

pub(super) async fn stop(id: String) {
    on_main(move || with(&id, |now| finish(now, None))).await;
}

pub(super) async fn forget(id: String) {
    on_main(move || {
        NOW.with_borrow_mut(|now| {
            if now.as_ref().is_some_and(|now| now.id == id) {
                *now = None;
            }
        })
    })
    .await;
}

/// A Mac has no sessions: every app may record.
#[cfg(target_os = "macos")]
mod session {
    pub(super) fn open() -> Result<(), &'static str> {
        Ok(())
    }
    pub(super) fn close() {}
}

/// The app's part of the phone's sound: what it does with it, and who has the microphone.
#[cfg(not(target_os = "macos"))]
mod session {
    use std::{ptr::NonNull, sync::Once};

    use block2::RcBlock;
    use objc2_avf_audio::{
        AVAudioSession, AVAudioSessionCategoryOptions, AVAudioSessionCategoryPlayAndRecord,
        AVAudioSessionInterruptionNotification, AVAudioSessionInterruptionTypeKey,
        AVAudioSessionModeDefault, AVAudioSessionSetActiveOptions,
    };
    use objc2_foundation::{NSNotification, NSNotificationCenter, NSNumber, NSOperationQueue};

    pub(super) fn open() -> Result<(), &'static str> {
        watch();
        // SAFETY: on the main thread; constants of AVFAudio.
        unsafe {
            let session = AVAudioSession::sharedInstance();
            let record = AVAudioSessionCategoryPlayAndRecord.ok_or("failed")?;
            let mode = AVAudioSessionModeDefault.ok_or("failed")?;
            let options = AVAudioSessionCategoryOptions::DefaultToSpeaker
                | AVAudioSessionCategoryOptions::AllowBluetoothHFP;
            session
                .setCategory_mode_options_error(record, mode, options)
                .map_err(|_| "failed")?;
            session.setActive_error(true).map_err(|_| "busy")
        }
    }

    pub(super) fn close() {
        // What played before goes on.
        // SAFETY: on the main thread.
        let _ = unsafe {
            AVAudioSession::sharedInstance().setActive_withOptions_error(
                false,
                AVAudioSessionSetActiveOptions::NotifyOthersOnDeactivation,
            )
        };
    }

    /// A call takes the microphone: the recording waits, and goes on after it.
    fn watch() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            let heard = RcBlock::new(|note: NonNull<NSNotification>| {
                // SAFETY: the notification is valid while it is delivered, on the main queue.
                let began = unsafe {
                    let Some(key) = AVAudioSessionInterruptionTypeKey else {
                        return;
                    };
                    let kind = note
                        .as_ref()
                        .userInfo()
                        .and_then(|info| info.objectForKey(key));
                    kind.and_then(|kind| {
                        kind.downcast_ref::<NSNumber>()
                            .map(|kind| kind.as_usize() == 1)
                    })
                    .unwrap_or(false)
                };
                super::NOW.with_borrow_mut(|now| {
                    let Some(now) = now.as_mut().filter(|now| now.ended.is_none()) else {
                        return;
                    };
                    now.held = began;
                    if !began {
                        // SAFETY: on the main thread. It goes on in the same file.
                        unsafe {
                            let _ = AVAudioSession::sharedInstance().setActive_error(true);
                            now.recorder.record();
                        }
                    }
                });
            });
            // SAFETY: the center keeps the block for as long as the app runs.
            let token = unsafe {
                NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
                    AVAudioSessionInterruptionNotification,
                    None,
                    Some(&NSOperationQueue::mainQueue()),
                    &heard,
                )
            };
            std::mem::forget(token);
        });
    }
}
