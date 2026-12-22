//! Rune's app around the shell.

use std::cell::Cell;
use std::process::ExitCode;
use std::sync::mpsc::channel;
use std::thread;
use std::time::Duration;

use devryan_app_ui::type_;
use devryan_edge::sys;
use rune::{App, AppSpec, CloseResponse, GpuBackend, QuitResponse};

use crate::options::Options;
use crate::sessions::SessionsPage;
use crate::shell::{Bell, News, Shell, carry};
use crate::{launch_report, page::Page};

const SIZE: (f32, f32) = (1280.0, 800.0);
const MIN_SIZE: (f32, f32) = (420.0, 480.0);
/// How soon a stop signal is seen.
const STOP_CHECK: Duration = Duration::from_millis(200);

/// The app of `shell`, without its command line and window options: what the tests run headless.
pub fn app(shell: impl FnOnce() -> Shell + 'static) -> App<Shell> {
    let spec = AppSpec {
        min_size: Some(MIN_SIZE),
        fonts: type_::FONTS,
        families: type_::FAMILIES,
        setup: Some(Shell::attend),
        poll: Some(|shell: &mut Shell, _, tx| shell.poll(tx)),
        ..AppSpec::without_init("DevRyan", SIZE, |shell: &Shell, cx| shell.view(cx))
    };
    App::new_with(spec, shell)
        .on_quit_request_with_reason(|shell, reason, _| {
            // A session that ends does not wait for a server; the edge stops it when the app is gone.
            if shell.quit(reason.is_session_end()) {
                QuitResponse::Quit
            } else {
                QuitResponse::Defer
            }
        })
        // The only window is the app, until there are more (step 2).
        .on_close_request(|shell, _| if shell.quit(false) { CloseResponse::Close } else { CloseResponse::Defer })
}

pub fn run(options: Options) -> ExitCode {
    let bell = Bell::default();
    let (tell, news) = channel();
    sys::install_stop_handler();
    let (stop, wake_stop) = (tell.clone(), bell.wake());
    thread::spawn(move || {
        while !sys::stop_requested() {
            thread::sleep(STOP_CHECK);
        }
        let _ = stop.send(News::StopRequested);
        wake_stop();
    });
    let backend = options.backend;
    let shell = move || {
        Shell::new(
            news,
            carry(backend, tell, bell.wake()),
            Box::new(SessionsPage::default()) as Box<dyn Page>,
            bell,
        )
    };
    let seen = Cell::new(false);
    let app = app(shell).gpu_backend(GpuBackend::Metal).on_frame_presented(move |_| {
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
