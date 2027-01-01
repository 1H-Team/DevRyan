//! What a window shows while its server has not let the user in: the wait, the
//! sign-in, and why there is no way in. The words and measures are today's
//! (`packages/ui/src/components/auth/SessionAuthGate.tsx`, `desktopRecoveryConfig.ts`
//! and the English messages).

use devryan_app_lifecycle::{Access, Gate, Refusal};
use rune::{Align, Autofill, Cx, El, TextEdit, Tx, col, edit_access, text, text_input};

use crate::controls::{Kind, button};
use crate::theme::Theme;
use crate::{screens, type_};

/// What the user has typed. The password leaves it when it is sent.
#[derive(Default)]
pub struct Form {
    pub email: TextEdit,
    pub password: TextEdit,
}

/// What the screen asks of the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wish {
    SignIn,
    /// The test identity with this role.
    Test(String),
    Retry,
    UseLocal,
}

/// The server a window waits for.
pub struct Door<'a> {
    /// The app's name for the server.
    pub id: &'a str,
    /// The user's name for another machine's; `None` for this one's own.
    pub label: Option<&'a str>,
    /// Another machine's.
    pub address: Option<&'a str>,
    /// What is sent there can be read on the way.
    pub open: bool,
    /// The window is at it because of a link from outside the app.
    pub by_link: bool,
    /// The user was in, and the session is over.
    pub ended: bool,
    /// What it answered; `None` while it is asked.
    pub access: Option<&'a Access>,
    /// It has said how it wants to be asked, and is asked now.
    pub signing_in: Option<&'a Gate>,
    /// The last password was not right.
    pub wrong: bool,
    pub form: &'a Form,
}

/// How the app hears the screen, and where it keeps what is typed for the server of a [`Door::id`].
pub struct Hears<S> {
    pub wish: fn(&mut S, Wish, &mut Tx),
    pub form: for<'a> fn(&'a mut S, &str) -> &'a mut Form,
}

impl<S> Clone for Hears<S> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<S> Copy for Hears<S> {}

const WIDTH: f32 = 320.0;
const SERVER: &str = "server";

pub fn view<S: 'static>(door: &Door, theme: &Theme, cx: &Cx<S>, hears: Hears<S>) -> El {
    let content = match (door.signing_in, door.access) {
        (Some(gate), _) | (None, Some(Access::Asked(gate))) => ask(door, gate, theme, hears),
        (None, Some(Access::Refused(refusal))) => refused(door, *refusal, theme, hears),
        (None, Some(Access::Granted(_)) | None) => screens::waiting(theme, "Connecting…"),
    };
    screens::framed(content, theme, cx)
}

fn wish<S: 'static>(theme: &Theme, key: &'static str, words: &str, kind: Kind, hears: Hears<S>, wish: Wish) -> El {
    button(theme, key, words, kind, move |state: &mut S, tx: &mut Tx| (hears.wish)(state, wish.clone(), tx))
}

/// The words for a refusal: its title and what to do.
pub fn refusal(refusal: Refusal, label: Option<&str>) -> (&'static str, String) {
    match (refusal, label) {
        (Refusal::Unreachable, Some(host)) => (
            "Remote Server Unreachable",
            format!("Could not connect to \"{host}\". Check your network connection and verify the server address."),
        ),
        (Refusal::Unreachable, None) => (
            "Unable to reach server",
            "We could not verify the UI session. Check that the service is running and try again.".into(),
        ),
        (Refusal::NotDevRyan, host) => (
            "Incompatible Server",
            format!(
                "The server at \"{}\" is not running DevRyan. Verify the address points to a DevRyan server.",
                host.unwrap_or("unknown")
            ),
        ),
        (Refusal::Unexpected, _) => (
            "Unexpected server response",
            "DevRyan responded, but the session result was not recognized. Retry or check the server logs.".into(),
        ),
        (Refusal::IdentityUnavailable, _) => (
            "Identity service unavailable",
            "DevRyan is running, but the identity service could not be reached. Your saved session has not been discarded.".into(),
        ),
        (Refusal::AccountsRequired, _) => (
            "Managed accounts required",
            "Managed Remote requires Supabase-backed individual accounts. Configure managed accounts on the DevRyan host, then retry.".into(),
        ),
        (Refusal::SchemaOutdated, _) => (
            "Database update required",
            "The identity database is older than this version of DevRyan. Apply the pending Supabase migration, then retry.".into(),
        ),
        (Refusal::TooManyAttempts { minutes: 1 }, _) => ("Too many attempts", "Please wait 1 minute before trying again.".into()),
        (Refusal::TooManyAttempts { minutes }, _) => ("Too many attempts", format!("Please wait {minutes} minutes before trying again.")),
    }
}

fn refused<S: 'static>(door: &Door, why: Refusal, theme: &Theme, hears: Hears<S>) -> El {
    let (title, detail) = refusal(why, door.label);
    let mut ways = vec![];
    if door.label.is_some() {
        ways.push(wish(theme, "use-local", "Use Local", Kind::Outline, hears, Wish::UseLocal));
    }
    if why != Refusal::NotDevRyan {
        let words = if (why, door.label.is_some()) == (Refusal::Unreachable, true) {
            "Retry Connection"
        } else {
            "Retry"
        };
        ways.push(wish(theme, "retry", words, Kind::Default, hears, Wish::Retry));
    }
    screens::alert(theme, title, vec![screens::paragraph(&detail, theme.muted.into()).key("message")], ways)
}

fn ask<S: 'static>(door: &Door, gate: &Gate, theme: &Theme, hears: Hears<S>) -> El {
    let (title, detail) = match gate {
        Gate { tunnel: true, .. } => (
            "Tunnel access required",
            "Open this tunnel using the one-time connect link from the desktop app.",
        ),
        Gate { accounts: true, .. } => ("Sign in to DevRyan", "Use the account assigned by your administrator."),
        _ => ("Unlock DevRyan", "This session is password-protected."),
    };
    let head = col()
        .items_center()
        .gap(4.0)
        .child(screens::heading(theme, title))
        .child(screens::paragraph(detail, theme.muted.into()).key("message"))
        .children(about(door).into_iter().map(|(key, words)| match key {
            SERVER => screens::paragraph(&words, theme.foreground.into()).key(key),
            _ => screens::paragraph(&words, theme.warning.into()).key(key).role("alert"),
        }));
    let mut page = col()
        .key("sign-in")
        .role("form")
        .label(title)
        .items_center()
        .w_full()
        .max_w(WIDTH)
        .gap(24.0)
        .child(head);
    if !gate.tunnel {
        page = page.children(tests(gate, theme, hears)).child(form(door, gate, theme, hears));
    }
    if door.label.is_some() {
        let hint = screens::paragraph("Use Local if remote is unreachable.", theme.muted.into());
        let local = wish(theme, "use-local", "Use Local", Kind::Outline, hears, Wish::UseLocal);
        page = page.child(col().items_center().gap(4.0).child(local).child(hint));
    }
    page
}

/// Who gets the password, and what to know before it is typed.
fn about(door: &Door) -> Vec<(&'static str, String)> {
    let server = match (door.label, door.address) {
        (Some(label), Some(address)) if label != address => format!("{label} ({address})"),
        (Some(name), _) | (None, Some(name)) => name.into(),
        (None, None) => "This computer".into(),
    };
    let mut about = vec![(SERVER, format!("Server: {server}"))];
    let mut warn = |key, words: &str| about.push((key, words.into()));
    if door.ended {
        warn("ended", "Your session has ended. Sign in again to continue.");
    }
    if door.by_link {
        warn("by-link", "A link outside DevRyan opened this server. Sign in only if you expected that.");
    }
    if door.open {
        warn(
            "open",
            "The connection to this server is not encrypted. Others on the network can read what you send, your password too.",
        );
    }
    about
}

/// The test identities a server offers on its own machine: no password is typed for them.
fn tests<S: 'static>(gate: &Gate, theme: &Theme, hears: Hears<S>) -> Option<El> {
    if gate.tests.is_empty() {
        return None;
    }
    let words = "Use a reserved test identity without entering a password.";
    let buttons = gate.tests.iter().map(|(role, label)| {
        let key = if role == "admin" { "test-admin" } else { "test-developer" };
        wish(theme, key, label, Kind::Outline, hears, Wish::Test(role.clone())).w_full()
    });
    Some(
        col()
            .items_center()
            .w_full()
            .gap(8.0)
            .child(text("Agent verification").font(type_::label()).color(theme.foreground.into()))
            .child(screens::paragraph(words, theme.muted.into()))
            .children(buttons),
    )
}

fn form<S: 'static>(door: &Door, gate: &Gate, theme: &Theme, hears: Hears<S>) -> El {
    let busy = door.signing_in.is_some();
    let mut fields = vec![];
    if gate.accounts {
        let id = door.id.to_owned();
        let email = field(theme, "email", "Email address", &door.form.email, busy, hears).autofill(Autofill::Username);
        fields.push(email.on_edit(edit_access(move |state: &mut S| &mut (hears.form)(state, &id).email)));
    }
    let id = door.id.to_owned();
    let password = field(theme, "password", "Enter password", &door.form.password, busy, hears)
        .secure()
        .autofill(Autofill::CurrentPassword)
        .invalid(door.wrong)
        .on_edit(edit_access(move |state: &mut S| &mut (hears.form)(state, &id).password));
    fields.push(if door.wrong {
        password.described_by("wrong").border(1.0, theme.error.into())
    } else {
        password
    });
    let words = if busy { "Connecting…" } else { "Connect" };
    let ready = !busy && !door.form.password.text.is_empty() && (!gate.accounts || !door.form.email.text.trim().is_empty());
    let connect = wish(theme, "connect", words, Kind::Default, hears, Wish::SignIn).w_full().disabled(!ready);
    let form = col().w_full().gap(8.0).children(fields).child(connect);
    if !door.wrong {
        return form;
    }
    form.child(
        screens::paragraph("Incorrect password. Try again.", theme.error.into())
            .key("wrong")
            .role("alert")
            .align(Align::Start),
    )
}

/// `packages/ui/src/components/ui/input.tsx`.
fn field<S: 'static>(theme: &Theme, key: &'static str, words: &str, edit: &TextEdit, busy: bool, hears: Hears<S>) -> El {
    text_input(edit, type_::FIELD)
        .single_line()
        .key(key)
        .label(words)
        .placeholder(words, theme.muted.into())
        .color(theme.foreground.into())
        .fill(theme.elevated.into())
        .border(1.0, theme.border.faded(0.6).into())
        .radius(10.0)
        .w_full()
        .h(36.0)
        .px(12.0)
        .align_y(Align::Center)
        .disabled(busy)
        .on_submit(move |state: &mut S, tx| (hears.wish)(state, Wish::SignIn, tx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_password_is_asked_for_with_the_servers_name_and_what_to_mind() {
        let form = Form::default();
        let home = Door {
            id: "local",
            label: None,
            address: None,
            open: false,
            by_link: false,
            ended: false,
            access: None,
            signing_in: None,
            wrong: false,
            form: &form,
        };
        assert_eq!(about(&home), [(SERVER, "Server: This computer".into())]);
        let office = Door {
            label: Some("Office"),
            address: Some("http://10.0.0.2"),
            open: true,
            by_link: true,
            ended: true,
            ..home
        };
        let about = about(&office);
        assert_eq!(about[0].1, "Server: Office (http://10.0.0.2)");
        assert_eq!(about.iter().map(|(key, _)| *key).collect::<Vec<_>>(), [SERVER, "ended", "by-link", "open"]);
        assert!(about[3].1.contains("not encrypted"));
    }

    #[test]
    fn a_host_is_named_and_a_wait_is_counted() {
        assert!(refusal(Refusal::Unreachable, Some("Office")).1.contains("\"Office\""));
        assert!(refusal(Refusal::TooManyAttempts { minutes: 1 }, None).1.contains("1 minute "));
        assert!(refusal(Refusal::TooManyAttempts { minutes: 3 }, None).1.contains("3 minutes "));
    }
}
