//! Getting a screenshot, apart from the OS calls: waiting for ScreenCaptureKit,
//! and the `screencapture` command for when it does not deliver.

use pointback_core::config::excludes;
use std::time::{Duration, Instant};

/// How long ScreenCaptureKit, and after it the command, may take.
pub const LIMIT: Duration = Duration::from_secs(5);
/// After a time out, what did not answer is not asked again for this long.
const LEAVE_ALONE: Duration = Duration::from_secs(300);

/// What ScreenCaptureKit's completion handlers report, in this order.
pub enum Answer<T> {
    /// The list of what can be captured came; the picture is asked for.
    Content,
    Picture(Result<T, String>),
}

/// Why a way of taking a picture gave none.
#[derive(Clone, Debug, PartialEq)]
pub enum Trouble {
    TimedOut(String),
    Failed(String),
}

/// Wait for the picture. `receive` returns the next answer, or nothing when
/// none came within the given time.
pub fn await_picture<T>(
    limit: Duration,
    mut receive: impl FnMut(Duration) -> Option<Answer<T>>,
) -> Result<T, Trouble> {
    let started = Instant::now();
    let mut step = "shareable content (the list of what is on screen)";
    loop {
        match receive(limit.saturating_sub(started.elapsed())) {
            Some(Answer::Content) => step = "image",
            Some(Answer::Picture(result)) => return result.map_err(Trouble::Failed),
            None => {
                let seconds = limit.as_secs();
                let why = format!("ScreenCaptureKit timed out after {seconds} s waiting for the {step}");
                return Err(Trouble::TimedOut(why));
            }
        }
    }
}

/// Whether a window on screen shows an excluded app. An icon in the menu bar
/// (layer 25) shows none of its content.
pub fn shows_private(exclude: &[String], owner: &str, layer: i64, alpha: f64, height: f64) -> bool {
    alpha > 0.0 && !(layer == 25 && height <= 40.0) && excludes(exclude, owner)
}

/// ScreenCaptureKit first, else the command, and what both did before.
#[derive(Default)]
pub struct Backup {
    /// Not to be asked until then, with the reason.
    kit_left: Option<(Instant, String)>,
    command_left: Option<(Instant, String)>,
    why: Option<String>,
}

impl Backup {
    /// Why ScreenCaptureKit did not take the latest picture.
    pub fn why(&self) -> Option<&str> {
        self.why.as_deref()
    }

    /// `private` names an excluded app that is on screen. The command cannot
    /// leave one out, so there is then no picture from it.
    pub fn take<T>(
        &mut self,
        now: Instant,
        kit: impl FnOnce() -> Result<T, Trouble>,
        mut private: impl FnMut() -> Option<String>,
        command: impl FnOnce() -> Result<T, Trouble>,
    ) -> Result<T, String> {
        let waiting = |left: &Option<(Instant, String)>| {
            left.as_ref().filter(|(until, _)| now < *until).map(|(_, why)| why.clone())
        };
        let why = match waiting(&self.kit_left) {
            Some(why) => why,
            None => match kit() {
                Ok(picture) => {
                    (self.kit_left, self.why) = (None, None);
                    return Ok(picture);
                }
                Err(Trouble::TimedOut(why)) => {
                    self.kit_left = Some((now + LEAVE_ALONE, why.clone()));
                    why
                }
                Err(Trouble::Failed(why)) => why,
            },
        };
        self.why = Some(why.clone());
        let refused = |app: String| format!("{app} is on screen and only ScreenCaptureKit can leave it out ({why})");
        if let Some(app) = private() {
            return Err(refused(app));
        }
        if let Some(earlier) = waiting(&self.command_left) {
            return Err(format!("{why}; {earlier}"));
        }
        let picture = command().map_err(|trouble| match trouble {
            Trouble::TimedOut(e) => {
                self.command_left = Some((now + LEAVE_ALONE, e.clone()));
                format!("{why}; {e}")
            }
            Trouble::Failed(e) => format!("{why}; {e}"),
        })?;
        // One may have appeared while the picture was taken.
        match private() {
            Some(app) => Err(refused(app)),
            None => Ok(picture),
        }
    }
}

#[cfg(unix)]
#[cfg_attr(not(target_os = "macos"), allow(unused_imports))] // Else only tests use it.
pub use command::screencapture;

#[cfg(unix)]
mod command {
    use super::Trouble;
    use pointback_core::geom::Rect;
    use pointback_core::model::Image;
    use pointback_core::render;
    use std::io::Read;
    use std::os::unix::fs::DirBuilderExt;
    use std::path::PathBuf;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    /// A folder that only this user can read, removed with what is in it.
    struct Private(PathBuf);

    impl Private {
        fn new() -> std::io::Result<Self> {
            let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
            let dir = std::env::temp_dir().join(format!("pointback-shot-{}-{nanos}", std::process::id()));
            // Fails if anything is there already, a link included.
            std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
            Ok(Self(dir))
        }
    }

    impl Drop for Private {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Run `screencapture` (given as `command`) for one display, counted from 1
    /// with the main one first. `bounds` is the area that display covers.
    pub fn screencapture(
        mut command: Command,
        display: usize,
        bounds: Rect,
        limit: Duration,
    ) -> Result<Image, Trouble> {
        let failed = |e: String| Trouble::Failed(format!("screencapture: {e}"));
        let folder = Private::new().map_err(|e| failed(e.to_string()))?;
        let file = folder.0.join("screen.png");
        // Without a sound.
        command.args(["-x", "-D", &display.to_string()]).arg(&file);
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
        let mut child = command.spawn().map_err(|e| failed(e.to_string()))?;
        let started = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().map_err(|e| failed(e.to_string()))? {
                break status;
            }
            if started.elapsed() >= limit {
                let _ = child.kill();
                let _ = child.wait();
                let why = format!("screencapture timed out after {} s", limit.as_secs());
                return Err(Trouble::TimedOut(why));
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        if !status.success() {
            let mut said = String::new();
            if let Some(mut stderr) = child.stderr.take() {
                let _ = stderr.read_to_string(&mut said);
            }
            return Err(failed(format!("{status} {}", said.trim())));
        }
        let image = render::load_png(&file).map_err(|e| failed(e.to_string()))?;
        // The number of a display is not its identity: check the shape.
        let shape = bounds.w / bounds.h;
        if (f64::from(image.width) / f64::from(image.height) - shape).abs() > 0.02 * shape {
            return Err(failed(format!("the picture is not of display {display}")));
        }
        Ok(image)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answers(list: Vec<Answer<u8>>) -> Result<u8, Trouble> {
        let mut list = list.into_iter();
        await_picture(LIMIT, |_| list.next())
    }

    #[test]
    fn a_time_out_names_the_step() {
        let told = |result| match result {
            Err(Trouble::TimedOut(why)) => why,
            other => panic!("{other:?}"),
        };
        assert!(told(answers(vec![])).ends_with("shareable content (the list of what is on screen)"));
        assert!(told(answers(vec![Answer::Content])).ends_with("for the image"));
        assert_eq!(answers(vec![Answer::Content, Answer::Picture(Ok(7))]), Ok(7));
        assert_eq!(answers(vec![Answer::Picture(Err("no".into()))]), Err(Trouble::Failed("no".into())));
    }

    #[test]
    fn a_menu_bar_icon_shows_nothing_of_an_excluded_app() {
        let exclude = ["1password".to_string()];
        let shows = |owner, layer, alpha, height| shows_private(&exclude, owner, layer, alpha, height);
        assert!(shows("1Password 8", 0, 1.0, 600.0));
        assert!(shows("1Password", 101, 1.0, 200.0), "a menu of it");
        assert!(!shows("1Password", 25, 1.0, 24.0));
        assert!(!shows("1Password", 0, 0.0, 600.0));
        assert!(!shows("Safari", 0, 1.0, 600.0));
    }

    fn late() -> Result<u8, Trouble> {
        Err(Trouble::TimedOut("kit late".into()))
    }

    #[test]
    fn after_a_time_out_nobody_waits_for_it_again() {
        let mut backup = Backup::default();
        let start = Instant::now();
        assert_eq!(backup.take(start, late, || None, || Ok(2)), Ok(2));
        assert_eq!(backup.why(), Some("kit late"));
        let soon = start + Duration::from_secs(10);
        assert_eq!(backup.take(soon, || panic!("waited again"), || None, || Ok(3)), Ok(3));
        // Much later it gets another chance.
        let later = start + LEAVE_ALONE;
        assert_eq!(backup.take(later, || Ok(4), || None, || panic!("not needed")), Ok(4));
        assert_eq!(backup.why(), None);
    }

    #[test]
    fn a_command_that_hangs_is_not_waited_for_again_either() {
        let mut backup = Backup::default();
        let start = Instant::now();
        let hangs = || Err(Trouble::TimedOut("command late".into()));
        assert_eq!(backup.take(start, late, || None, hangs), Err("kit late; command late".into()));
        let again = backup.take::<u8>(start, || panic!("kit"), || None, || panic!("command"));
        assert_eq!(again, Err("kit late; command late".to_string()));
    }

    #[test]
    fn a_quick_failure_is_tried_again_next_time() {
        let mut backup = Backup::default();
        let start = Instant::now();
        let fails = || Err(Trouble::Failed("kit broke".into()));
        assert_eq!(backup.take(start, fails, || None, || Ok(1)), Ok(1));
        assert_eq!(backup.take(start, || Ok(2), || None, || panic!("not needed")), Ok(2));
    }

    #[test]
    fn the_command_never_shows_an_excluded_app() {
        let mut backup = Backup::default();
        let there = || Some("KeePassXC".to_string());
        let error = backup.take(Instant::now(), late, there, || panic!("ran")).unwrap_err();
        assert!(error.contains("KeePassXC") && error.contains("kit late"), "{error}");

        // It appears while the picture is taken.
        let mut asked = 0;
        let appears = || {
            asked += 1;
            (asked > 1).then(|| "KeePassXC".to_string())
        };
        assert!(backup.take(Instant::now(), late, appears, || Ok(1)).is_err());
    }

    #[cfg(unix)]
    mod command {
        use super::*;
        use pointback_core::geom::Rect;
        use pointback_core::model::Image;
        use pointback_core::render::save_png;
        use std::path::{Path, PathBuf};
        use std::process::Command;

        /// A shell script in place of `screencapture`: `$4` is the file.
        fn stand_in(script: &str) -> Command {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", script, "sh"]);
            command
        }

        fn temp(name: &str) -> PathBuf {
            let dir = std::env::temp_dir().join(format!("pointback-command-{}-{name}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            dir
        }

        fn quoted(path: &Path) -> String {
            format!("'{}'", path.display())
        }

        #[test]
        fn the_picture_is_read_from_a_private_folder_and_removed() {
            let dir = temp("good");
            let picture = Image { width: 4, height: 2, rgba: [9, 8, 7, 255].repeat(8) };
            save_png(&picture, &dir.join("screen.png")).unwrap();
            let script = format!(
                "echo \"$1 $2 $3\" > {0}/args; echo \"$4\" > {0}/path; ls -ld \"$(dirname \"$4\")\" > {0}/mode; \
                 cp {0}/screen.png \"$4\"",
                quoted(&dir)
            );
            let bounds = Rect::new(0.0, 0.0, 200.0, 100.0);
            assert_eq!(screencapture(stand_in(&script), 2, bounds, LIMIT), Ok(picture));
            let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap();
            assert_eq!(read("args").trim(), "-x -D 2");
            assert!(read("mode").starts_with("drwx------"), "{}", read("mode"));
            let file = PathBuf::from(read("path").trim());
            assert!(!file.parent().unwrap().exists());

            // Of a display with another shape.
            let tall = Rect::new(0.0, 0.0, 100.0, 200.0);
            assert!(matches!(screencapture(stand_in(&script), 2, tall, LIMIT), Err(Trouble::Failed(_))));
            std::fs::remove_dir_all(dir).unwrap();
        }

        #[test]
        fn a_command_that_fails_or_hangs_says_so() {
            let bounds = Rect::new(0.0, 0.0, 200.0, 100.0);
            let failed = screencapture(stand_in("echo nope >&2; exit 1"), 1, bounds, LIMIT);
            assert!(matches!(&failed, Err(Trouble::Failed(e)) if e.contains("nope")), "{failed:?}");
            let started = Instant::now();
            let hung = screencapture(stand_in("exec sleep 30"), 1, bounds, Duration::from_millis(100));
            assert!(matches!(hung, Err(Trouble::TimedOut(_))), "{hung:?}");
            assert!(started.elapsed() < Duration::from_secs(10));
        }
    }
}
