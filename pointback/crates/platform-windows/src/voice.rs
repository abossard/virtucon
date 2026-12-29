//! Continuous dictation with the Windows speech recognizer.

use crate::worker::Queue;
use pointback_core::model::RemarkSource;
use pointback_core::platform::Input;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::core::{Error, Ref, HSTRING};
use windows::Foundation::TypedEventHandler;
use windows::Globalization::Language;
use windows::Media::SpeechRecognition::{
    SpeechContinuousRecognitionCompletedEventArgs as CompletedArgs,
    SpeechContinuousRecognitionResultGeneratedEventArgs as ResultArgs, SpeechRecognitionResultStatus, SpeechRecognizer,
};

/// A session that ends sooner than this after its start did not really run.
const QUICK: Duration = Duration::from_secs(3);
const MAX_QUICK: u32 = 5;

pub struct Voice {
    recognizer: SpeechRecognizer,
    active: Arc<AtomicBool>,
}

fn explain(e: Error) -> String {
    let hint = match e.code().0 as u32 {
        0x8004_5509 => {
            "speech recognition is turned off: enable Settings > Privacy & security > Speech > Online speech recognition"
        }
        0x8007_0005 => {
            "microphone access is blocked: enable Settings > Privacy & security > Microphone > Let desktop apps access"
        }
        _ => "speech recognition failed",
    };
    format!("{hint} ({})", e.message())
}

/// Why listening must not be started again after it ended with `status`, having
/// ended too soon `quick` times in a row.
fn stopped_by(status: SpeechRecognitionResultStatus, quick: u32) -> Option<&'static str> {
    use SpeechRecognitionResultStatus as Status;
    match status {
        // Silence ends a session; that is normal.
        Status::Success | Status::TimeoutExceeded | Status::PauseLimitExceeded if quick < MAX_QUICK => None,
        Status::Success | Status::TimeoutExceeded | Status::PauseLimitExceeded => Some("it keeps ending at once"),
        Status::NetworkFailure => Some("no network"),
        Status::MicrophoneUnavailable => Some("the microphone is not available"),
        Status::AudioQualityFailure => Some("the sound is too poor"),
        Status::UserCanceled => Some("it was cancelled"),
        _ => Some("speech recognition failed"),
    }
}

impl Voice {
    /// An empty `language` means the speech language of the system. A failure
    /// later on is reported as a notice that names `note_key`.
    pub fn start(language: &str, note_key: &str, queue: Arc<Queue>) -> Result<Voice, String> {
        let language = if language.is_empty() {
            SpeechRecognizer::SystemSpeechLanguage()
        } else {
            Language::CreateLanguage(&HSTRING::from(language))
        }
        .map_err(explain)?;
        let recognizer = SpeechRecognizer::Create(&language).map_err(explain)?;
        let compiled = recognizer.CompileConstraintsAsync().and_then(|o| o.join()).map_err(explain)?;
        let status = compiled.Status().map_err(explain)?;
        if status != SpeechRecognitionResultStatus::Success {
            return Err(format!("speech recognition is not available for this language (status {})", status.0));
        }
        let session = recognizer.ContinuousRecognitionSession().map_err(explain)?;
        let active = Arc::new(AtomicBool::new(true));

        let results = queue.clone();
        session
            .ResultGenerated(&TypedEventHandler::new(move |_, args: Ref<ResultArgs>| {
                let result = args.ok()?.Result()?;
                let text = result.Text()?.to_string_lossy();
                if text.trim().is_empty() {
                    return Ok(());
                }
                // WinRT time counts 100 ns from 1601.
                let started = result.PhraseStartTime().map(|t| (t.universal_time - 116_444_736_000_000_000) / 10_000);
                let started_unix_ms = started.ok().filter(|&ms| ms > 0).map_or_else(crate::win::unix_ms, |ms| ms as u64);
                results.push(Input::Remark { text, source: RemarkSource::Voice, started_unix_ms });
                Ok(())
            }))
            .map_err(explain)?;

        // The session ends by itself after silence; start it again while wanted.
        let wanted = active.clone();
        let again = session.clone();
        let note_key = note_key.to_string();
        // When the running session started, and how many in a row ended at once.
        let runs = Mutex::new((Instant::now(), 0));
        session
            .Completed(&TypedEventHandler::new(move |_, args: Ref<CompletedArgs>| {
                if !wanted.load(Ordering::SeqCst) {
                    return Ok(());
                }
                let status = args.ok().and_then(|a| a.Status()).unwrap_or(SpeechRecognitionResultStatus::Unknown);
                let mut runs = runs.lock().unwrap_or_else(|e| e.into_inner());
                runs.1 = if runs.0.elapsed() < QUICK { runs.1 + 1 } else { 0 };
                let reason = match stopped_by(status, runs.1) {
                    Some(reason) => Some(reason.to_string()),
                    None => {
                        runs.0 = Instant::now();
                        again.StartAsync().and_then(|a| a.join()).err().map(explain)
                    }
                };
                // Not when it failed because listening was just turned off.
                if let Some(reason) = reason.filter(|_| wanted.load(Ordering::SeqCst)) {
                    let text = format!("Voice stopped: {reason}. {note_key} types a remark.");
                    queue.push(Input::Notice { text });
                }
                Ok(())
            }))
            .map_err(explain)?;

        session.StartAsync().and_then(|a| a.join()).map_err(explain)?;
        Ok(Voice { recognizer, active })
    }
}

impl Drop for Voice {
    fn drop(&mut self) {
        self.active.store(false, Ordering::SeqCst);
        if let Ok(stopping) = self.recognizer.ContinuousRecognitionSession().and_then(|s| s.StopAsync()) {
            let _ = stopping.join();
        }
        let _ = self.recognizer.Close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use SpeechRecognitionResultStatus as Status;

    #[test]
    fn restarts_after_silence_and_gives_up_on_failures() {
        for normal in [Status::Success, Status::TimeoutExceeded, Status::PauseLimitExceeded] {
            assert_eq!(stopped_by(normal, 0), None);
            assert!(stopped_by(normal, MAX_QUICK).is_some(), "a restart loop must end");
        }
        for failure in [Status::NetworkFailure, Status::MicrophoneUnavailable, Status::Unknown] {
            assert!(stopped_by(failure, 0).is_some());
        }
    }
}
