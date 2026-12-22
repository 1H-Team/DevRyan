//! Notifications of the system. Only an app in a bundle has them; started from
//! the checkout, `rune-notify` drops them.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::Sender;

use devryan_app_backend::Notice;
use rune_notify::Notification;

use crate::command::Command;
use crate::owner::News;
use crate::page::Wake;

const SESSION: &str = "session";

/// Shows a notice to the user.
pub type Notify = Box<dyn Fn(Notice)>;

/// The system's notifications. A click comes back as [`News::Clicked`], also the one that started the app.
pub fn system(news: Sender<News>, wake: Wake) -> Notify {
    rune_notify::on_click(move |click| {
        let session = click.get(SESSION).map(str::to_owned);
        let _ = news.send(News::Clicked(session.map(Command::OpenSession)));
        wake();
    });
    Box::new(|notice| {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        // An id that was used before would replace that notification, also an earlier start's.
        let id = format!("{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let post = Notification::new(id, notice.title).body(notice.body).sound(true);
        rune_notify::post(&match notice.session {
            Some(session) => post.info(SESSION, session),
            None => post,
        });
    })
}
