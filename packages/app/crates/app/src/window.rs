//! Rune's app around the shell.

use std::cell::{Cell, OnceCell};
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::channel;
use std::thread;
use std::time::Duration;

use devryan_app_ui::type_;
use devryan_edge::sys;
use rune::{App, AppHandle, AppSpec, GpuBackend, QuitResponse, SharedWindowSpec};

use crate::launch_report;
use crate::options::Options;
use crate::owner::{News, Owner, carry};
use crate::page::Wake;
use crate::sessions::SessionsPage;
use crate::shell::Shell;

const SIZE: (f32, f32) = (1280.0, 800.0);
const MIN_SIZE: (f32, f32) = (420.0, 480.0);
/// How soon a stop signal is seen.
const STOP_CHECK: Duration = Duration::from_millis(200);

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
    app.on_quit_request_with_reason(|shell, reason, tx| {
        // A session that ends does not wait for a server; the edge stops it when the app is gone.
        if shell.quit(reason.is_session_end(), tx) {
            QuitResponse::Quit
        } else {
            QuitResponse::Defer
        }
    })
    .on_close_request(|shell, tx| shell.close(tx))
    .on_reopen(|shell, _, _| shell.reopen())
}

/// A window beside the first, on the same shell.
pub fn another(key: &str) -> SharedWindowSpec<Shell> {
    SharedWindowSpec::new(key, "DevRyan", SIZE, |shell: &Shell, cx| shell.view(cx))
        .min_size(MIN_SIZE)
        .poll(|shell, _, tx| shell.poll(tx))
        .on_close_request(|shell, tx| shell.close(tx))
        .on_close(|shell, tx| {
            if let Some(key) = tx.window_key() {
                shell.forget(key);
            }
        })
}

pub fn run(options: Options) -> ExitCode {
    #[cfg(feature = "driver")]
    let quiet = options.inspect.is_some();
    #[cfg(not(feature = "driver"))]
    let quiet = false;
    let (tell, news) = channel();
    sys::install_stop_handler();
    let stop = tell.clone();
    let backend = options.backend;
    let app = app(move |app| {
        let wake: Wake = {
            let app = app.clone();
            Arc::new(move || app.wake())
        };
        let owner = Owner::new(news, carry(backend, tell, wake.clone()), wake);
        Shell::new(owner, app, || Box::new(SessionsPage::default()), quiet)
    });
    let windows = app.handle();
    thread::spawn(move || {
        while !sys::stop_requested() {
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
