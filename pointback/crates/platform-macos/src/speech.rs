//! Voice remarks: SFSpeechRecognizer fed by AVAudioEngine. All recognizer and
//! engine objects live on one thread of their own.

use crate::helpers::Outage;
use crate::utterance::{Segmenter, Utterance};
use crate::worker::now_ms;
use block2::RcBlock;
use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::Bool;
use objc2::AnyThread;
use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};
use objc2_avf_audio::{AVAudioEngine, AVAudioPCMBuffer, AVAudioTime};
use objc2_foundation::{ns_string, NSBundle, NSError, NSLocale, NSString};
use objc2_speech::{
    SFSpeechAudioBufferRecognitionRequest, SFSpeechRecognitionResult, SFSpeechRecognitionTask, SFSpeechRecognizer,
    SFSpeechRecognizerAuthorizationStatus,
};
use std::collections::VecDeque;
use std::ptr::NonNull;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

enum Cmd {
    Start(String),
    /// With a sender, the remaining words go there instead of to `heard`.
    Stop(Option<Sender<Vec<Utterance>>>),
    Heard {
        id: u64,
        text: String,
        is_final: bool,
    },
    Failed {
        id: u64,
        message: String,
    },
}

pub struct Speech {
    tx: Sender<Cmd>,
}

impl Speech {
    pub fn new(heard: impl Fn(Utterance) + Send + 'static, problem: impl Fn(String) + Send + 'static) -> Speech {
        let (tx, rx) = channel();
        let own = tx.clone();
        std::thread::spawn(move || run(rx, own, heard, problem));
        Speech { tx }
    }

    pub fn start(&self, language: &str) {
        let _ = self.tx.send(Cmd::Start(language.into()));
    }

    /// Stop listening and wait a moment for the last words.
    pub fn stop(&self) -> Vec<Utterance> {
        let (tx, rx) = channel();
        let _ = self.tx.send(Cmd::Stop(Some(tx)));
        rx.recv_timeout(Duration::from_secs(3)).unwrap_or_default()
    }
}

/// Whether listening can work, without prompting. macOS kills a process that
/// asks for these permissions without the usage strings in its Info.plist.
pub fn check() -> Result<(), String> {
    let bundle = NSBundle::mainBundle();
    let keys = [ns_string!("NSSpeechRecognitionUsageDescription"), ns_string!("NSMicrophoneUsageDescription")];
    if keys.iter().any(|k| bundle.objectForInfoDictionaryKey(k).is_none()) {
        return Err("voice input needs Pointback.app (packaging/macos/bundle.sh)".into());
    }
    // SAFETY: class methods without preconditions.
    let speech = unsafe { SFSpeechRecognizer::authorizationStatus() };
    if speech == SFSpeechRecognizerAuthorizationStatus::Denied
        || speech == SFSpeechRecognizerAuthorizationStatus::Restricted
    {
        return Err("Speech Recognition is not allowed in System Settings > Privacy & Security".into());
    }
    let mic = microphone_status()?;
    if mic == AVAuthorizationStatus::Denied || mic == AVAuthorizationStatus::Restricted {
        return Err("Microphone is not allowed in System Settings > Privacy & Security".into());
    }
    Ok(())
}

fn microphone_status() -> Result<AVAuthorizationStatus, String> {
    // SAFETY: the constant is exported by AVFoundation; audio is a valid type.
    unsafe {
        let audio = AVMediaTypeAudio.ok_or("no audio media type")?;
        Ok(AVCaptureDevice::authorizationStatusForMediaType(audio))
    }
}

/// Ask for what is undetermined and wait for the answer.
fn authorize() -> Result<(), String> {
    check()?;
    let wait = Duration::from_secs(60);
    // SAFETY: the blocks have the declared signatures and are copied by the
    // frameworks; the usage strings were checked above.
    unsafe {
        if SFSpeechRecognizer::authorizationStatus() == SFSpeechRecognizerAuthorizationStatus::NotDetermined {
            let (tx, rx) = channel();
            SFSpeechRecognizer::requestAuthorization(&RcBlock::new(move |_: SFSpeechRecognizerAuthorizationStatus| {
                let _ = tx.send(());
            }));
            let _ = rx.recv_timeout(wait);
        }
        if microphone_status()? == AVAuthorizationStatus::NotDetermined {
            let (tx, rx) = channel();
            let audio = AVMediaTypeAudio.ok_or("no audio media type")?;
            AVCaptureDevice::requestAccessForMediaType_completionHandler(
                audio,
                &RcBlock::new(move |_: Bool| {
                    let _ = tx.send(());
                }),
            );
            let _ = rx.recv_timeout(wait);
        }
        if SFSpeechRecognizer::authorizationStatus() != SFSpeechRecognizerAuthorizationStatus::Authorized {
            return Err("Speech Recognition was not allowed".into());
        }
    }
    if microphone_status()? != AVAuthorizationStatus::Authorized {
        return Err("Microphone was not allowed".into());
    }
    Ok(())
}

fn run(rx: Receiver<Cmd>, tx: Sender<Cmd>, heard: impl Fn(Utterance), problem: impl Fn(String)) {
    let mut live: Option<Live> = None;
    // Commands that arrived while the last words were awaited.
    let mut queued = VecDeque::new();
    loop {
        let command = match queued.pop_front() {
            Some(command) => Some(command),
            None => match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(command) => Some(command),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            },
        };
        autoreleasepool(|_| {
            match command {
                Some(Cmd::Start(language)) if live.is_none() => match Live::start(&language, tx.clone()) {
                    Ok(started) => live = Some(started),
                    Err(e) => problem(format!("Voice input did not start: {e}")),
                },
                Some(Cmd::Stop(reply)) => {
                    let rest = live.take().map_or_else(Vec::new, |l| l.finish(&rx, &mut queued));
                    match reply {
                        Some(reply) => drop(reply.send(rest)),
                        None => rest.into_iter().for_each(&heard),
                    }
                }
                Some(command) => {
                    if let Some(u) = live.as_mut().and_then(|l| l.result(command)) {
                        heard(u);
                    }
                }
                None => {}
            }
            if let Some(l) = live.as_mut() {
                if let Err(e) = l.tick(&heard) {
                    problem(format!("Voice input stopped: {e}"));
                    live.take().into_iter().flat_map(|l| l.finish(&rx, &mut queued)).for_each(&heard);
                }
            }
        });
    }
}

/// The recognizer for `language`, or for the system's language when empty.
fn recognizer(language: &str) -> Result<Retained<SFSpeechRecognizer>, String> {
    let named = |name: &NSString| {
        let locale = NSLocale::localeWithLocaleIdentifier(name);
        // SAFETY: plain initializer.
        unsafe { SFSpeechRecognizer::initWithLocale(SFSpeechRecognizer::alloc(), &locale) }
    };
    if !language.is_empty() {
        return named(&NSString::from_str(language)).ok_or_else(|| format!("no speech recognition for '{language}'"));
    }
    NSLocale::preferredLanguages()
        .firstObject()
        .and_then(|first| named(&first))
        // The recognizer's own idea of the person's language.
        // SAFETY: plain initializer.
        .or_else(|| unsafe { SFSpeechRecognizer::init(SFSpeechRecognizer::alloc()) })
        .ok_or_else(|| "no speech recognition for the system language; set voice.language in the config".into())
}

/// The request the microphone currently feeds.
struct Feed(Option<Retained<SFSpeechAudioBufferRecognitionRequest>>);

// SAFETY: the request is only used under the mutex, and appending audio from
// the audio thread is its documented use.
unsafe impl Send for Feed {}

struct Live {
    tx: Sender<Cmd>,
    recognizer: Retained<SFSpeechRecognizer>,
    engine: Retained<AVAudioEngine>,
    feed: Arc<Mutex<Feed>>,
    tasks: Vec<Retained<SFSpeechRecognitionTask>>,
    segmenter: Segmenter,
    opened: u64,
    quick_failures: u32,
    last_error: String,
    /// Set while the audio is down.
    outage: Outage,
}

impl Live {
    fn start(language: &str, tx: Sender<Cmd>) -> Result<Live, String> {
        authorize()?;
        let recognizer = recognizer(language)?;
        // SAFETY: plain initializer.
        let engine = unsafe { AVAudioEngine::new() };
        let mut live = Live {
            tx,
            recognizer,
            engine,
            feed: Arc::new(Mutex::new(Feed(None))),
            tasks: Vec::new(),
            segmenter: Segmenter::default(),
            opened: 0,
            quick_failures: 0,
            last_error: String::new(),
            outage: Outage::default(),
        };
        live.open();
        live.start_audio()?;
        Ok(live)
    }

    fn start_audio(&mut self) -> Result<(), String> {
        let feed = self.feed.clone();
        let append = RcBlock::new(move |buffer: NonNull<AVAudioPCMBuffer>, _: NonNull<AVAudioTime>| {
            if let Ok(feed) = feed.lock() {
                if let Some(request) = &feed.0 {
                    // SAFETY: the buffer is valid during the call.
                    unsafe { request.appendAudioPCMBuffer(buffer.as_ref()) };
                }
            }
        });
        // SAFETY: a tap is installed only after removing an earlier one and
        // only with a usable format, which would otherwise raise an exception.
        // The engine copies the block.
        unsafe {
            let input = self.engine.inputNode();
            let format = input.outputFormatForBus(0);
            if format.sampleRate() <= 0.0 || format.channelCount() == 0 {
                return Err("no microphone".into());
            }
            input.removeTapOnBus(0);
            input.installTapOnBus_bufferSize_format_block(0, 1024, Some(&format), RcBlock::as_ptr(&append));
            self.engine.prepare();
            self.engine.startAndReturnError().map_err(|e| e.localizedDescription().to_string())
        }
    }

    /// Begin the request for the next utterance.
    fn open(&mut self) {
        self.opened = now_ms();
        let id = self.segmenter.open(self.opened);
        let tx = self.tx.clone();
        let handler = RcBlock::new(move |result: *mut SFSpeechRecognitionResult, error: *mut NSError| {
            // SAFETY: both arguments are valid objects or null.
            unsafe {
                if let Some(result) = result.as_ref() {
                    let text = result.bestTranscription().formattedString().to_string();
                    let _ = tx.send(Cmd::Heard { id, text, is_final: result.isFinal() });
                }
                if let Some(error) = error.as_ref() {
                    let _ = tx.send(Cmd::Failed { id, message: error.localizedDescription().to_string() });
                }
            }
        });
        // SAFETY: request setup and task start; the recognizer copies the block.
        unsafe {
            let request = SFSpeechAudioBufferRecognitionRequest::new();
            request.setShouldReportPartialResults(true);
            // Keep the audio on this computer where the language allows it.
            request.setRequiresOnDeviceRecognition(self.recognizer.supportsOnDeviceRecognition());
            request.setAddsPunctuation(true);
            let task = self.recognizer.recognitionTaskWithRequest_resultHandler(&request, &handler);
            self.tasks.push(task);
            if let Ok(mut feed) = self.feed.lock() {
                feed.0 = Some(request);
            }
        }
        if self.tasks.len() > 4 {
            self.tasks.remove(0);
        }
    }

    fn end_request(&mut self) {
        let request = self.feed.lock().ok().and_then(|mut f| f.0.take());
        if let Some(request) = request {
            // SAFETY: ending the audio of a live request.
            unsafe { request.endAudio() };
        }
        self.segmenter.end_current(now_ms());
    }

    fn result(&mut self, command: Cmd) -> Option<Utterance> {
        match command {
            Cmd::Heard { id, text, is_final } => {
                if !text.is_empty() {
                    self.quick_failures = 0;
                }
                self.segmenter.result(id, &text, is_final, now_ms())
            }
            Cmd::Failed { id, message } => {
                // An ended request reporting "no speech" is normal.
                if self.segmenter.is_current(id) && now_ms().saturating_sub(self.opened) < 3000 {
                    self.quick_failures += 1;
                }
                self.last_error = message;
                self.segmenter.failed(id)
            }
            _ => None,
        }
    }

    fn tick(&mut self, heard: &impl Fn(Utterance)) -> Result<(), String> {
        let now = now_ms();
        self.segmenter.expire(now).into_iter().for_each(heard);
        // A change of audio device stops the engine.
        // SAFETY: property read.
        if !unsafe { self.engine.isRunning() } && !self.restart_audio(now)? {
            return Ok(());
        }
        if self.segmenter.wants_restart(now) {
            self.end_request();
        }
        if !self.segmenter.has_current() {
            if self.quick_failures >= 5 {
                return Err(self.last_error.clone());
            }
            self.open();
        }
        Ok(())
    }

    /// Start over with a new engine: an old one can still report the old
    /// device's format, and a tap with that raises an exception that ends the
    /// app. The new device may be missing for a moment, so this is tried for a
    /// while. True once audio runs again.
    fn restart_audio(&mut self, now: u64) -> Result<bool, String> {
        if self.outage.begin(now) {
            self.silence();
            // The words so far; the next request may have another sample rate.
            self.end_request();
        }
        if !self.outage.due(now) {
            return Ok(false);
        }
        // SAFETY: plain initializer.
        self.engine = unsafe { AVAudioEngine::new() };
        match self.start_audio() {
            Ok(()) => {
                self.outage.end();
                self.open();
                Ok(true)
            }
            Err(e) if self.outage.too_long(now) => Err(e),
            Err(_) => Ok(false),
        }
    }

    fn silence(&self) {
        // SAFETY: removing a tap that may not exist is allowed.
        unsafe {
            self.engine.inputNode().removeTapOnBus(0);
            self.engine.stop();
        }
    }

    fn finish(mut self, rx: &Receiver<Cmd>, queued: &mut VecDeque<Cmd>) -> Vec<Utterance> {
        self.silence();
        self.end_request();
        let mut rest = Vec::new();
        let deadline = Instant::now() + Duration::from_millis(1500);
        while !self.segmenter.is_settled() && Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(c @ (Cmd::Heard { .. } | Cmd::Failed { .. })) => rest.extend(self.result(c)),
                Ok(other) => queued.push_back(other),
                Err(_) => {}
            }
            rest.extend(self.segmenter.expire(now_ms()));
        }
        rest.extend(self.segmenter.drain());
        // SAFETY: cancelling finished tasks is allowed.
        self.tasks.iter().for_each(|t| unsafe { t.cancel() });
        rest
    }
}
