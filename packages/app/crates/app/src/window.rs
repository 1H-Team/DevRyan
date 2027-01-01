//! Rune's app around the shell.

use std::cell::{Cell, OnceCell};
use std::path::Path;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::channel;
use std::thread;
use std::time::Duration;

use devryan_app_ui::type_;
use devryan_edge::sys;
use rune::{App, AppHandle, AppSpec, GpuBackend, PowerEvent, QuitResponse, SharedWindowSpec};

use crate::hosts::Hosts;
use crate::launch_report;
use crate::link;
use crate::menu;
use crate::notice;
use crate::options::Options;
use crate::owner::{News, Owner, carry};
use crate::page::Wake;
use crate::place::Places;
use crate::sessions::SessionsPage;
use crate::settings;
use crate::shell::Shell;

/// The app's name for the system: one process of it runs for a user.
pub const APP_ID: &str = "dev.devryan.desktop";
const SIZE: (f32, f32) = (1280.0, 800.0);
const MIN_SIZE: (f32, f32) = (800.0, 520.0);
/// How soon a stop signal is seen.
const STOP_CHECK: Duration = Duration::from_millis(200);
/// How many of those pass between two looks at the settings' file.
const SETTINGS_CHECK: u32 = 5;

/// The app of `shell`, without its command line and window options: what the tests run headless.
pub fn app(shell: impl FnOnce(AppHandle<Shell>) -> Shell + 'static) -> App<Shell> {
    let spec = AppSpec {
        min_size: Some(MIN_SIZE),
        fonts: type_::FONTS,
        families: type_::FAMILIES,
        poll: Some(|shell: &mut Shell, _, tx| shell.poll(tx)),
        ..AppSpec::without_init("DevRyan", SIZE, |shell: &Shell, cx| shell.view(cx))
    };
    // The state is made when the app runs, by which time the app has a handle to give it.
    let own = Rc::new(OnceCell::new());
    let app = App::new_with(spec, {
        let own = own.clone();
        move || shell(own.get().cloned().expect("the handle is set below, before the app runs"))
    });
    let _ = own.set(app.handle());
    menu::items(|_| false)
        .into_iter()
        .fold(app, App::menu_item)
        .on_quit_request_with_reason(|shell, reason, tx| {
            // A session that ends does not wait for a server; the edge stops it when the app is gone.
            if shell.quit(reason.is_session_end(), tx) {
                QuitResponse::Quit
            } else {
                QuitResponse::Defer
            }
        })
        .on_close_request(|shell, tx| shell.close(tx))
        .on_focus(|shell, focused, tx| shell.focus(focused, tx))
        .on_quit(|shell, _| shell.end())
        .on_placement(|shell, to, tx| {
            shell.placed(to, tx);
            false
        })
        .on_open_url(|shell, link, tx| shell.link(link, tx))
        .on_power(|shell, event, _| {
            if matches!(event, PowerEvent::DidWake { .. }) {
                shell.woke();
            }
        })
        .on_reopen(|shell, _, _| shell.reopen())
}

/// A window beside the first, on the same shell.
pub fn another(key: &str) -> SharedWindowSpec<Shell> {
    SharedWindowSpec::new(key, "DevRyan", SIZE, |shell: &Shell, cx| shell.view(cx))
        .min_size(MIN_SIZE)
        .poll(|shell, _, tx| shell.poll(tx))
        .on_focus(|shell, focused, tx| shell.focus(focused, tx))
        .on_close_request(|shell, tx| shell.close(tx))
        .on_close(|shell, tx| {
            if let Some(key) = tx.window_key() {
                shell.forget(key);
            }
        })
}

/// The name the one process goes by: the user's, and under the test driver the test home's own.
fn instance(quiet: bool) -> String {
    let home = std::env::home_dir().filter(|_| quiet);
    let home = home.as_deref().and_then(Path::file_name);
    home.map_or(APP_ID.into(), |home| format!("{APP_ID}.{}", home.display()))
}

pub fn run(options: Options) -> ExitCode {
    #[cfg(feature = "driver")]
    let quiet = options.inspect.is_some();
    #[cfg(not(feature = "driver"))]
    let quiet = false;
    rune::url_schemes(link::SCHEMES);
    // The one that runs has been asked to show itself, and has this start's links.
    if !rune::single_instance(&instance(quiet)) {
        return ExitCode::SUCCESS;
    }
    let (tell, news) = channel();
    sys::install_stop_handler();
    let stop = tell.clone();
    let backend = options.backend;
    let root = settings::data_root();
    let home = root.clone();
    let mut changes = root.clone().map(settings::Changes::of);
    let kept = root.as_deref().map(settings::read).unwrap_or_default();
    let places = root.map(|root| Places::load(root, &kept)).unwrap_or_default();
    let first = places.first();
    let app = app(move |app| {
        let wake: Wake = {
            let app = app.clone();
            Arc::new(move || app.wake())
        };
        let notify = notice::system(tell.clone(), wake.clone());
        let owner = Owner::new(news, carry(backend, tell, wake));
        let read = move || home.as_deref().map(|root| Hosts::read(&settings::read(root))).unwrap_or_default();
        let mut shell = Shell::new(owner, app, || Box::new(SessionsPage::default()), Box::new(read), places, notify, quiet);
        shell.keep_awake(kept["desktopKeepAwakeEnabled"] == true);
        shell.show_as(settings::appearance(&kept));
        shell
    });
    let app = match first {
        Some(place) => app.window_placement(place),
        None => app,
    };
    let windows = app.handle();
    thread::spawn(move || {
        for round in 0_u32.. {
            if sys::stop_requested() {
                break;
            }
            // The settings page is the server's, and any client of it may take a server away.
            if round % SETTINGS_CHECK == 0
                && let Some(settings) = changes.as_mut().and_then(settings::Changes::look)
            {
                let _ = stop.send(News::Hosts(Hosts::read(&settings)));
                windows.wake();
            }
            thread::sleep(STOP_CHECK);
        }
        let _ = stop.send(News::StopRequested);
        windows.wake();
    });
    let seen = Cell::new(false);
    let app = app.gpu_backend(GpuBackend::Metal).on_frame_presented(move |_| {
        if !seen.replace(true) {
            launch_report::first_frame();
        }
    });
    #[cfg(feature = "driver")]
    let app = match options.inspect {
        Some(socket) => app.args(["--inspect-socket".into(), socket, "--inspect-background".into()]).open_inactive(),
        None => app.args([]),
    };
    #[cfg(not(feature = "driver"))]
    let app = app.args([]);
    match app.try_run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("devryan-app: {error}");
            ExitCode::FAILURE
        }
    }
}
