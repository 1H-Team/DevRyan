//! The window: the version and nothing else.
use std::sync::atomic::{AtomicBool, Ordering};

use rune::{AppSpec, CpuFirst, Cx, El, col, text};
use serde_json::{Value, json};

use crate::Show;

struct State { line: String }

fn view(s: &State, _: &mut Cx<State>) -> El {
    let t = rune::tok::theme(true);
    col().w_full().h_full().center().fill(t.bg).child(text(s.line.clone()).font(rune::tok::type_::TITLE).color(t.text))
}

/// `no_gpu` names a GPU that no Mac has and forbids Rune's CPU renderer, which is what a Mac without a Metal device
/// would give an app that insists on one. `inactive` leaves the keyboard where it is.
pub fn show(s: Show) -> Result<(), String> {
    if s.no_gpu {
        // SAFETY: Rune has not started; the only other thread waits on the guardian's channel.
        unsafe { std::env::set_var("WGPU_ADAPTER_NAME", "e3x-no-such-gpu"); }
    }
    let gpu = s.log.clone();
    rune::on_gpu(move |event| gpu.event("gpu", json!(format!("{event:?}"))));
    let (no_gpu, inactive, line, first) = (s.no_gpu, s.inactive, format!("DevRyan {} (E3-x test app)", s.version), AtomicBool::new(true));
    s.log.event("window-start", Value::Null);
    let app = AppSpec::without_init("DevRyan", (480.0, 200.0), view).with_state(State { line })
        .args(Vec::new())
        .on_frame_drawn(move |_| if first.swap(false, Ordering::Relaxed) { s.log.event("first-frame", Value::Null); s.drawn(); });
    let app = if inactive { app.open_inactive() } else { app };
    if no_gpu { app.cpu_first(CpuFirst::Off) } else { app }.try_run()
}
