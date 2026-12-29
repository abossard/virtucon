//! The thread that encodes images and saves the session while the person works.

use crate::geom::Rect;
use crate::model::{Mark, Screenshot, Session};
use crate::{bundle, render, trajectory};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;

const CROP_MARGIN: f64 = 40.0;

pub(super) enum Job {
    Shot {
        shot: Arc<Screenshot>,
        path: PathBuf,
    },
    /// Draw `marks` on a shot, and one of them on a cut-out of it.
    Annotate {
        clean: PathBuf,
        bounds: Rect,
        /// The shot, if still in memory; otherwise it is read from `clean`.
        shot: Option<Arc<Screenshot>>,
        marks: Vec<Mark>,
        out: PathBuf,
        crop: Option<(Box<Mark>, Rect, PathBuf)>,
    },
    Save {
        session: Box<Session>,
        dir: PathBuf,
    },
}

pub(super) struct Writer {
    jobs: Option<Sender<Job>>,
    thread: Option<JoinHandle<()>>,
    errors: Receiver<String>,
}

impl Writer {
    pub fn new() -> Writer {
        let (jobs, queue) = channel();
        let (report, errors) = channel();
        let thread =
            std::thread::Builder::new().name("pointback-writer".into()).spawn(move || run(queue, report));
        match thread {
            Ok(thread) => Writer { jobs: Some(jobs), thread: Some(thread), errors },
            // Without a thread nothing is saved until the final write; `send` reports it.
            Err(_) => Writer { jobs: None, thread: None, errors },
        }
    }

    /// False if the job could not be queued.
    pub fn send(&self, job: Job) -> bool {
        self.jobs.as_ref().is_some_and(|j| j.send(job).is_ok())
    }

    pub fn error(&self) -> Option<String> {
        self.errors.try_recv().ok()
    }

    /// Wait until every queued file is written.
    pub fn finish(&mut self) -> Vec<String> {
        self.jobs = None;
        if self.thread.take().is_some_and(|t| t.join().is_err()) {
            return vec!["the image writer stopped unexpectedly".into()];
        }
        self.errors.try_iter().take(1).collect()
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.finish();
    }
}

fn run(queue: Receiver<Job>, report: Sender<String>) {
    let mut font = None;
    let mut waiting = VecDeque::new();
    loop {
        if waiting.is_empty() {
            match queue.recv() {
                Ok(job) => waiting.push_back(job),
                Err(_) => return,
            }
        }
        waiting.extend(queue.try_iter());
        let Some(job) = waiting.pop_front() else { continue };
        let failed = |path: &Path, e: std::io::Error| {
            let _ = report.send(format!("{}: {e}", path.display()));
        };
        match job {
            Job::Shot { shot, path } => {
                if let Err(e) = render::save_png(&shot.image, &path) {
                    failed(&path, e);
                }
            }
            Job::Annotate { clean, bounds, shot, marks, out, crop } => {
                let shot = match shot.or_else(|| load(&clean, bounds).map(Arc::new)) {
                    Some(shot) => shot,
                    None => {
                        failed(&clean, std::io::Error::other("cannot read the screenshot again"));
                        continue;
                    }
                };
                let font = font.get_or_insert_with(render::Font::system);
                let image = render::annotate(&shot, &marks, font.as_ref());
                if let Err(e) = render::save_png(&image, &out) {
                    failed(&out, e);
                }
                if let Some((mark, area, path)) = crop {
                    // Only the mark in question; its neighbours would confuse.
                    let part = cut_out(&shot, area);
                    let image = render::annotate(&part, std::slice::from_ref(&*mark), font.as_ref());
                    if let Err(e) = render::save_png(&image, &path) {
                        failed(&path, e);
                    }
                }
            }
            Job::Save { mut session, dir } => {
                // A newer snapshot replaces this one.
                if waiting.iter().any(|j| matches!(j, Job::Save { .. })) {
                    continue;
                }
                session.timeline.sort_by_key(|e| e.at);
                session.trajectory = trajectory::derive(&session);
                if let Err(e) = bundle::write(&session, &dir) {
                    failed(&dir, e);
                }
            }
        }
    }
}

/// The part of a shot around `area`, with the screen area it covers.
fn cut_out(shot: &Screenshot, area: Rect) -> Screenshot {
    let image = render::crop(shot, area, CROP_MARGIN);
    let scale = if shot.bounds.w > 0.0 { f64::from(shot.image.width) / shot.bounds.w } else { 1.0 };
    // The same rounding to whole pixels as in `render::crop`.
    let start = |a: f64, origin: f64| ((a - CROP_MARGIN - origin) * scale).floor().max(0.0) / scale + origin;
    let (x, y) = (start(area.x, shot.bounds.x), start(area.y, shot.bounds.y));
    let bounds = Rect::new(x, y, f64::from(image.width) / scale, f64::from(image.height) / scale);
    Screenshot { image, bounds }
}

fn load(path: &Path, bounds: Rect) -> Option<Screenshot> {
    let file = std::io::BufReader::new(std::fs::File::open(path).ok()?);
    let mut reader = png::Decoder::new(file).read_info().ok()?;
    let mut rgba = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut rgba).ok()?;
    rgba.truncate(info.buffer_size());
    let image = crate::model::Image { width: info.width, height: info.height, rgba };
    Some(Screenshot { image, bounds })
}
