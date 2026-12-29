//! Continuous dictation with the Windows speech recognizer.

use crate::worker::Queue;
use pointback_core::model::RemarkSource;
use pointback_core::platform::Input;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use windows::core::{Error, Ref, HSTRING};
use windows::Foundation::TypedEventHandler;
use windows::Globalization::Language;
use windows::Media::SpeechRecognition::{
    SpeechContinuousRecognitionResultGeneratedEventArgs as ResultArgs, SpeechRecognitionResultStatus, SpeechRecognizer,
};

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

impl Voice {
    pub fn start(language: &str, queue: Arc<Queue>) -> Result<Voice, String> {
        let language = Language::CreateLanguage(&HSTRING::from(language)).map_err(explain)?;
        let recognizer = SpeechRecognizer::Create(&language).map_err(explain)?;
        let compiled = recognizer.CompileConstraintsAsync().and_then(|o| o.join()).map_err(explain)?;
        let status = compiled.Status().map_err(explain)?;
        if status != SpeechRecognitionResultStatus::Success {
            return Err(format!("speech recognition is not available for this language (status {})", status.0));
        }
        let session = recognizer.ContinuousRecognitionSession().map_err(explain)?;
        let active = Arc::new(AtomicBool::new(true));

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
                queue.push(Input::Remark { text, source: RemarkSource::Voice, started_unix_ms });
                Ok(())
            }))
            .map_err(explain)?;

        // The session ends by itself after silence; start it again while wanted.
        let wanted = active.clone();
        let again = session.clone();
        session
            .Completed(&TypedEventHandler::new(move |_, _| {
                if wanted.load(Ordering::SeqCst) {
                    let _ = again.StartAsync();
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
