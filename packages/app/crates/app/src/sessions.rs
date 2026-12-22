//! The only page yet: how many sessions the signed-in owner has. It stands for
//! what comes in its place, and proves the way: the owner's session, HTTP
//! through the edge, OpenCode's start over the channel.

use std::sync::mpsc::{Receiver, channel};
use std::thread;

use devryan_app_backend::Connection;
use devryan_app_lifecycle::Failure;
use devryan_app_ui::controls::{Kind, button};
use devryan_app_ui::{Theme, screens, type_};
use rune::{Cx, El, LiveRegion, col, text};
use serde_json::Value;

use crate::launch_report::milestone;
use crate::page::{Page, Wake, on};
use crate::shell::Shell;

const PAGE: usize = 100;

#[derive(Debug, Default)]
enum Count {
    #[default]
    Waiting,
    Known(usize),
    Failed(Failure),
}

#[derive(Default)]
pub struct SessionsPage {
    count: Count,
    source: Option<(Connection, Wake)>,
    /// Dropped with the connection: a late answer of an earlier one reaches nobody.
    coming: Option<Receiver<Result<usize, Failure>>>,
}

impl SessionsPage {
    fn load(&mut self) {
        let Some((connection, wake)) = self.source.clone() else { return };
        let (tell, coming) = channel();
        self.coming = Some(coming);
        self.count = Count::Waiting;
        thread::spawn(move || {
            let _ = tell.send(
                connection
                    .start_open_code()
                    .and_then(|()| count(|path| connection.get(path).map(|answer| (answer.status, answer.next_cursor, answer.body)))),
            );
            wake();
        });
    }

    fn words(&self) -> String {
        match &self.count {
            Count::Waiting => "Starting OpenCode…".into(),
            Count::Known(1) => "1 session".into(),
            Count::Known(count) => format!("{count} sessions"),
            Count::Failed(failure) => screens::described(failure),
        }
    }
}

type Fetched = Result<(u16, Option<String>, Value), Failure>;

/// Counts the owner's sessions, page by page.
fn count(mut get: impl FnMut(&str) -> Fetched) -> Result<usize, Failure> {
    let (mut total, mut cursor) = (0, None::<String>);
    loop {
        let from = cursor.as_ref().map_or(String::new(), |cursor| format!("&cursor={}", encoded(cursor)));
        let (status, next, body) = get(&format!("/api/experimental/session?archived=false&limit={PAGE}{from}"))?;
        let Value::Array(sessions) = &body else {
            let reason = body["error"].as_str().unwrap_or("The sessions could not be loaded.");
            return Err(Failure::new(format!("http_{status}"), reason));
        };
        total += sessions.len();
        // A cursor that does not move would ask for ever.
        if next.is_none() || next == cursor || sessions.is_empty() {
            return Ok(total);
        }
        cursor = next;
    }
}

/// `encodeURIComponent`, for a cursor the server made.
fn encoded(text: &str) -> String {
    let plain = |byte: &u8| byte.is_ascii_alphanumeric() || b"-_.~".contains(byte);
    text.as_bytes()
        .iter()
        .map(|byte| if plain(byte) { char::from(*byte).to_string() } else { format!("%{byte:02X}") })
        .collect()
}

impl Page for SessionsPage {
    fn connect(&mut self, connection: Connection, wake: Wake) {
        self.source = Some((connection, wake));
        self.load();
    }

    fn disconnect(&mut self) {
        self.source = None;
        self.coming = None;
    }

    fn poll(&mut self) -> bool {
        let Some(Ok(counted)) = self.coming.as_ref().map(Receiver::try_recv) else {
            return false;
        };
        self.coming = None;
        self.count = match counted {
            Ok(count) => {
                milestone("sessions");
                Count::Known(count)
            }
            Err(failure) => Count::Failed(failure),
        };
        true
    }

    fn view(&self, theme: &Theme, _cx: &mut Cx<Shell>) -> El {
        let failed = matches!(self.count, Count::Failed(_));
        let colour = if failed { theme.error } else { theme.foreground };
        let words = text(self.words()).key("sessions").role("status").live_region(LiveRegion::Polite);
        let page = col()
            .center()
            .gap(16.0)
            .px(24.0)
            .child(words.font(type_::TITLE).color(colour.into()).align(rune::Align::Center));
        if !failed {
            return page;
        }
        page.child(button(theme, "retry", "Retry", Kind::Default, on(|page: &mut SessionsPage, _| page.load())))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn sessions(count: usize) -> Value {
        Value::Array(vec![json!({}); count])
    }

    #[test]
    fn every_page_counts_and_the_cursor_is_carried() {
        let mut asked = vec![];
        let total = count(|path| {
            asked.push(path.to_owned());
            Ok(if asked.len() == 1 {
                (200, Some("a/1".into()), sessions(100))
            } else {
                (200, None, sessions(3))
            })
        });
        assert_eq!(total, Ok(103));
        assert!(asked[1].ends_with("&cursor=a%2F1"), "{asked:?}");
    }

    #[test]
    fn an_endless_list_ends_and_an_error_is_told() {
        assert_eq!(count(|_| Ok((200, Some("same".into()), sessions(1)))), Ok(2));
        let refused = count(|_| Ok((401, None, json!({ "error": "Not signed in" }))));
        assert_eq!(refused, Err(Failure::new("http_401", "Not signed in")));
    }
}
