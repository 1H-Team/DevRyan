//! Where the first window was: kept in `app-window.json` in the data root, and
//! read once from the settings of the app before this one
//! (`desktopWindowState`, written by `packages/electron`). In points, which is
//! what both count in.

use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rune::WindowPlacement;
use serde_json::{Value, json};

const FILE: &str = "app-window.json";
/// The smallest a window comes back in: today's `MIN_RESTORE_WINDOW_*`.
const LEAST: (f64, f64) = (900.0, 560.0);
/// A window that is being dragged is written once it rests.
pub const REST: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug, PartialEq)]
struct Place {
    position: Option<(f64, f64)>,
    size: (f64, f64),
    maximized: bool,
    full_screen: bool,
}

impl Place {
    fn read(value: &Value) -> Option<Self> {
        let number = |key: &str| value[key].as_f64().filter(|number| number.abs() < 100_000.0);
        Some(Self {
            position: number("x").zip(number("y")),
            size: (number("width")?.max(LEAST.0), number("height")?.max(LEAST.1)),
            maximized: value["maximized"] == true,
            full_screen: value["fullscreen"] == true,
        })
    }
    fn json(self) -> Value {
        let (x, y) = self.position.unzip();
        json!({
            "x": x, "y": y, "width": self.size.0, "height": self.size.1,
            "maximized": self.maximized, "fullscreen": self.full_screen,
        })
    }
    /// macOS has no frame to return to for a window that fills the screen, so that one is `before`'s.
    fn of(now: WindowPlacement, before: Option<Self>) -> Self {
        let (width, height) = now.logical_content_size();
        let normal = Self {
            position: Some(now.logical_position()),
            size: (width.into(), height.into()),
            maximized: now.maximized,
            full_screen: now.full_screen,
        };
        match before {
            Some(before) if now.maximized || now.full_screen => Self {
                maximized: now.maximized,
                full_screen: now.full_screen,
                ..before
            },
            _ => normal,
        }
    }
    fn placement(self) -> Option<WindowPlacement> {
        let (x, y) = self.position?;
        Some(WindowPlacement {
            position: (x.round() as i32, y.round() as i32),
            content_size: (self.size.0.round() as u32, self.size.1.round() as u32),
            scale: 1.0,
            maximized: self.maximized,
            full_screen: self.full_screen,
            ..WindowPlacement::default()
        })
    }
}

/// The first window's place and whether it has still to be written.
#[derive(Default)]
pub struct Places {
    /// The data root; `None` keeps nothing.
    root: Option<PathBuf>,
    last: Option<Place>,
    moved: Option<Instant>,
}

impl Places {
    pub fn load(root: PathBuf, settings: &Value) -> Self {
        let own = fs::read(root.join(FILE)).ok();
        let own = own.and_then(|text| Place::read(&serde_json::from_slice(&text).ok()?));
        Self {
            last: own.or_else(|| Place::read(&settings["desktopWindowState"])),
            moved: None,
            root: Some(root),
        }
    }

    /// Where to open the first window; `None` leaves it to the system.
    pub fn first(&self) -> Option<WindowPlacement> {
        self.last?.placement()
    }

    pub fn moved(&mut self, to: WindowPlacement, now: Instant) {
        // A window in the Dock is where it was.
        if !to.minimized {
            self.last = Some(Place::of(to, self.last));
            self.moved = Some(now);
        }
    }

    /// Writes a window that rests (or, with `at_once`, one that moved at all). The folder is made by the
    /// server, which may still have to move the old one there: without it nothing is written.
    pub fn save(&mut self, now: Instant, at_once: bool) {
        let rests = self.moved.is_some_and(|moved| at_once || now.duration_since(moved) >= REST);
        let root = self.root.as_deref().filter(|root| rests && root.is_dir());
        if let (Some(root), Some(place)) = (root, self.last) {
            self.moved = None;
            if let Err(error) = write(root, &place.json()) {
                eprintln!("devryan-app: the window's place was not saved: {error}");
            }
        }
    }
}

/// Whole or not at all.
fn write(root: &Path, value: &Value) -> std::io::Result<()> {
    let (file, new) = (root.join(FILE), root.join(format!("{FILE}.new")));
    let mut open = fs::OpenOptions::new();
    open.write(true).create(true).truncate(true).mode(0o600);
    let written = open.open(&new).and_then(|mut to| to.write_all(format!("{value}\n").as_bytes()));
    let written = written.and_then(|()| fs::rename(&new, file));
    if written.is_err() {
        let _ = fs::remove_file(new);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_home::TestHome;

    fn at(position: (i32, i32), content_size: (u32, u32)) -> WindowPlacement {
        WindowPlacement {
            position,
            content_size,
            scale: 2.0,
            ..WindowPlacement::default()
        }
    }
    fn opens(places: &Places) -> ((i32, i32), (u32, u32), bool, bool) {
        let place = places.first().unwrap();
        (place.position, place.content_size, place.maximized, place.full_screen)
    }

    #[test]
    fn a_window_comes_back_where_it_rested() {
        let root = TestHome::new();
        let mut places = Places::load(root.to_path_buf(), &Value::Null);
        assert!(places.first().is_none());
        let start = Instant::now();
        places.moved(at((-200, 100), (2400, 1600)), start);
        places.save(start + REST / 2, false);
        assert!(!root.join(FILE).exists(), "it still moves");
        places.save(start + REST, false);
        let mut back = Places::load(root.to_path_buf(), &Value::Null);
        assert_eq!(opens(&back), ((-100, 50), (1200, 800), false, false), "points, not pixels");

        // Full screen comes back as such, and leaves to where the window was.
        let full = WindowPlacement {
            full_screen: true,
            ..at((0, 0), (6000, 4000))
        };
        back.moved(full, start);
        back.moved(
            WindowPlacement {
                minimized: true,
                ..at((9, 9), (9, 9))
            },
            start,
        );
        back.save(start, true);
        assert_eq!(opens(&Places::load(root.to_path_buf(), &Value::Null)), ((-100, 50), (1200, 800), false, true));
    }

    #[test]
    fn the_place_of_the_app_before_is_taken_over_once() {
        let root = TestHome::new();
        let settings = json!({ "desktopWindowState": { "x": 10, "y": 20, "width": 500, "height": 4000, "maximized": true, "fullscreen": false } });
        let mut places = Places::load(root.to_path_buf(), &settings);
        assert_eq!(opens(&places), ((10, 20), (900, 4000), true, false), "never smaller than today's app opens it");
        places.moved(at((2, 2), (2000, 1200)), Instant::now());
        places.save(Instant::now(), true);
        assert_eq!(opens(&Places::load(root.to_path_buf(), &settings)).0, (1, 1), "its own from then on");
    }

    #[test]
    fn what_is_no_place_opens_the_window_as_new_and_a_missing_folder_is_not_made() {
        let root = TestHome::new();
        for bad in ["", "[]", "{\"width\":\"1\"}", "{\"x\":1,\"y\":1,\"width\":1e300,\"height\":800}"] {
            fs::write(root.join(FILE), bad).unwrap();
            assert!(Places::load(root.to_path_buf(), &Value::Null).first().is_none(), "{bad}");
        }
        let missing = root.join("not-there");
        let mut places = Places::load(missing.clone(), &Value::Null);
        places.moved(at((0, 0), (2000, 1200)), Instant::now());
        places.save(Instant::now(), true);
        assert!(!missing.exists() && places.moved.is_some(), "it is written when the folder is there");
    }
}
