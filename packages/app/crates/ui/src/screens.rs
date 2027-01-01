//! What the window shows while there is no page to show: the start, a held
//! start, a start that failed, and the end. The words are today's app's
//! (`packages/electron/main.mjs`, `startup-splash.mjs`,
//! `packages/web/server/lib/opencode/runtime-host/runtime-bundle-recovery.js`)
//! wherever it has words for it.

use devryan_app_lifecycle::{Action, Consent, Failure, Held, Loss, Next, Progress, QuitRisk, State, Trouble};
use rune::{Align, Cx, El, LiveRegion, Tx, col, row, text};

use crate::controls::{Kind, button};
use crate::theme::Theme;
use crate::{logo, type_};

/// What a screen asks of the app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    Act(Action),
    CopyDiagnostics,
}

/// How the last copy of the diagnostics went.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Copied {
    #[default]
    NotYet,
    Yes,
    Failed,
}

/// Who hears a screen's buttons.
pub type Ask<S> = fn(&mut S, Request, &mut Tx);

const TEXT_WIDTH: f32 = 460.0;

/// The words for a phase of the start (`STARTUP_PHASE_STATUS`; `previous_server` is `index.js`'s wait).
pub fn phase(phase: &str) -> &'static str {
    match phase {
        "bundle_lease_recovery" => "Recovering the runtime…",
        "bundle_artifact_retention" | "bundle_artifact_rebind" => "Updating the runtime for this version…",
        "bundle_database_checkpoint" => "Updating the runtime: saving the database…",
        "bundle_data_copy" => "Updating the runtime: copying your data…",
        "bundle_candidate_preparation" => "Updating the runtime: checking the copy…",
        "bundle_selection" => "Updating the runtime: switching over…",
        "bundle_artifact_verification" => "Verifying the runtime…",
        "application_import" => "Loading DevRyan…",
        "web_host_construction" => "Starting local services…",
        "previous_server" => "Waiting for the previous DevRyan to finish closing…",
        _ => "Preparing the runtime…",
    }
}

fn status(progress: &Progress) -> &'static str {
    match progress {
        Progress::Launching => "Starting DevRyan…",
        Progress::Phase(name) => phase(name),
        Progress::PreviousStays => "The previous DevRyan is still closing. It has your data open, so this one waits for it.",
        Progress::SigningIn => "Loading DevRyan…",
    }
}

/// What the user is told about a backend that went away under a running app.
pub fn lost(loss: Loss) -> &'static str {
    match loss {
        Loss::Server => "The local service stopped unexpectedly.",
        Loss::Edge => "The connection to the local service was lost.",
    }
}

/// The message as Electron's page has it: with its code, once.
pub fn described(failure: &Failure) -> String {
    match (failure.message.trim(), failure.code.as_str()) {
        ("", "") => "The local service could not be started.".into(),
        ("", code) => format!("The local service could not be started. ({code})"),
        // Its text says all there is to say; the copied diagnostics have the code.
        (message, "native_runtime_artifacts_unverified") => message.into(),
        (message, code) if code.is_empty() || message.contains(code) => message.into(),
        (message, code) => format!("{message} ({code})"),
    }
}

/// The screen for `state`; `None` while the app runs and its page has the window.
pub fn view<S: 'static>(state: &State, copied: Copied, theme: &Theme, cx: &Cx<S>, ask: Ask<S>) -> Option<El> {
    let content = match state {
        State::Starting { progress, after, long, .. } => {
            let words = status(progress);
            let words = waiting(theme, &after.map_or(words.to_owned(), |loss| format!("{} {words}", lost(loss))));
            match progress {
                Progress::PreviousStays => {
                    let quit = act(theme, "quit", "Quit DevRyan", Kind::Outline, ask, Request::Act(Action::Quit));
                    col().items_center().gap(16.0).child(words).child(quit)
                }
                // No Retry: it would interrupt a long copy of the user's data, as Quit does. The next start throws a half
                // copy away and makes a new one (`discardCandidate` in runtime-bundle.js).
                _ if *long => {
                    let advice = paragraph(
                        "This is taking longer than usual. With a lot of data it can take several minutes, and waiting is safe. Quitting interrupts it, and DevRyan begins again at the next start.",
                        theme.muted.into(),
                    );
                    let quit = act(theme, "quit", "Quit DevRyan", Kind::Outline, ask, Request::Act(Action::Quit));
                    let ways = row().wrap().justify_center().gap(8.0).children([copy(theme, copied, ask), quit]);
                    let advice = advice.key("long").role("alert");
                    col().items_center().gap(16.0).child(words).child(advice).child(ways)
                }
                _ => words,
            }
        }
        State::Held { held, consent, .. } => recovery(theme, held, consent, copied, ask),
        State::Failed(failure) => trouble(theme, failure, copied, ask),
        State::Stopping { next: Next::Start, .. } => waiting(theme, "Restarting DevRyan…"),
        State::Stopping { next: Next::Quit, .. } | State::Quit => waiting(theme, "Closing DevRyan…"),
        State::Running { .. } => return None,
    };
    Some(framed(content, theme, cx))
}

/// `content` in the middle of the window, under the logo.
pub(crate) fn framed<S: 'static>(content: El, theme: &Theme, cx: &Cx<S>) -> El {
    let content = col()
        .items_center()
        .w_full()
        .max_w(520.0)
        .px(24.0)
        .gap(24.0)
        .child(logo::mark(theme, cx.window_width()))
        .child(content);
    col().key("screen").w_full().h_full().center().fill(theme.background.into()).child(content)
}

pub(crate) fn waiting(theme: &Theme, words: &str) -> El {
    paragraph(words, theme.muted.into())
        .key("status")
        .role("status")
        .live_region(LiveRegion::Polite)
}

pub(crate) fn paragraph(words: &str, colour: rune::Color) -> El {
    text(words).font(type_::BODY).color(colour).align(Align::Center).wrap().max_w(TEXT_WIDTH)
}

pub(crate) fn heading(theme: &Theme, words: &str) -> El {
    text(words)
        .key("title")
        .role("heading")
        .level(1)
        .font(type_::TITLE)
        .color(theme.foreground.into())
        .align(Align::Center)
}

/// A title, what is known, and the ways on, read out as they appear.
pub(crate) fn alert(theme: &Theme, title: &str, body: Vec<El>, buttons: Vec<El>) -> El {
    let title = heading(theme, title);
    let ways = row().wrap().justify_center().gap(8.0).children(buttons);
    let body = col().items_center().w_full().gap(8.0).child(title).children(body);
    col().key("alert").role("alert").items_center().w_full().gap(16.0).child(body).child(ways)
}

fn act<S: 'static>(theme: &Theme, key: &'static str, words: &str, kind: Kind, ask: Ask<S>, request: Request) -> El {
    button(theme, key, words, kind, move |state: &mut S, tx: &mut Tx| ask(state, request, tx))
}

fn copy<S: 'static>(theme: &Theme, copied: Copied, ask: Ask<S>) -> El {
    let words = match copied {
        Copied::NotYet => "Copy Diagnostics",
        Copied::Yes => "Copied",
        Copied::Failed => "Copy failed — try again",
    };
    act(theme, "copy-diagnostics", words, Kind::Outline, ask, Request::CopyDiagnostics)
}

fn trouble<S: 'static>(theme: &Theme, failure: &Failure, copied: Copied, ask: Ask<S>) -> El {
    let retry = || act(theme, "retry", "Retry", Kind::Default, ask, Request::Act(Action::Retry));
    let quit = |kind| act(theme, "quit", "Quit DevRyan", kind, ask, Request::Act(Action::Quit));
    let message = paragraph(&described(failure), theme.error.into()).key("message").selectable(true);
    let plain = |words| paragraph(words, theme.muted.into());
    match failure.trouble() {
        Trouble::Start => alert(theme, "Startup needs attention", vec![message], vec![copy(theme, copied, ask), retry()]),
        Trouble::DataInUse => {
            let advice = plain("Your data is open in another DevRyan. Quit it, then try again.");
            alert(
                theme,
                "Another DevRyan is running",
                vec![advice.key("message")],
                vec![quit(Kind::Outline), retry()],
            )
        }
        Trouble::RestartComputer => {
            let advice = plain("Recovery is prepared. Restart your computer, then reopen DevRyan. Restarting only the app cannot finish this recovery.");
            alert(
                theme,
                "Restart your computer to continue",
                vec![message, advice],
                vec![copy(theme, copied, ask), quit(Kind::Default)],
            )
        }
    }
}

fn recovery<S: 'static>(theme: &Theme, held: &Held, consent: &Consent, copied: Copied, ask: Ask<S>) -> El {
    let plain = |words| paragraph(words, theme.muted.into());
    let act = |key, words, kind, action| act(theme, key, words, kind, ask, Request::Act(action));
    let retained = plain("Your runtime bundles are retained. Provider and session work is paused while rollback credentials are reconciled.").key("message");
    let title = "Runtime recovery is required";
    match consent {
        Consent::Confirming => {
            let detail = plain("Both bundles will be kept. Recovery proceeds only if the original checkpoint and retained runtime still verify.");
            let buttons = vec![
                act("cancel", "Cancel", Kind::Outline, Action::CancelResume),
                act("confirm-resume", "Resume and restart", Kind::Default, Action::ConfirmResume),
            ];
            alert(theme, "Resume the retained runtime and restart DevRyan?", vec![detail.key("message")], buttons)
        }
        Consent::Resuming => alert(
            theme,
            title,
            vec![retained, plain("Resuming the retained runtime…").key("status").role("status")],
            vec![],
        ),
        Consent::Open | Consent::Refused(_) => {
            let mut body = vec![retained];
            let mut buttons = vec![];
            if let Consent::Refused(failure) = consent {
                body.push(paragraph(&described(failure), theme.error.into()).key("refused").selectable(true));
                buttons.push(copy(theme, copied, ask));
            }
            if held.can_resume {
                buttons.push(act("retry", "Retry", Kind::Outline, Action::Retry));
                buttons.push(act("resume", "Resume retained runtime", Kind::Default, Action::AskResume));
            } else {
                buttons.push(act("retry", "Retry", Kind::Default, Action::Retry));
            }
            alert(theme, title, body, buttons)
        }
    }
}

/// What a quit would interrupt, in the words of `quitConfirmationMessage` (packages/electron/quit-risk.mjs).
pub fn at_risk(risk: QuitRisk) -> String {
    let tasks = |count: Option<u64>, how: &str| {
        count.map(|count| match count {
            0 => format!("{how} scheduled tasks"),
            1 => format!("1 {how} scheduled task"),
            _ => format!("{count} {how} scheduled tasks"),
        })
    };
    let reasons = [
        risk.tunnel.then(|| "an active tunnel".into()),
        tasks(risk.running, "running"),
        tasks(risk.pending, "pending"),
        risk.unverified.then(|| "background activity that could not be verified".into()),
    ];
    let reasons: Vec<String> = reasons.into_iter().flatten().collect();
    let reasons = reasons.join(", ");
    format!("DevRyan detected {reasons}. Quitting now will stop owned background processes and may interrupt pending work.")
}

/// Over the page while the user decides whether the app may end. Escape and Return both keep it.
pub fn confirm_quit<S: 'static>(risk: QuitRisk, theme: &Theme, ask: Ask<S>) -> El {
    let act = |key, words, kind, action| act(theme, key, words, kind, ask, Request::Act(action));
    let detail = paragraph(&at_risk(risk), theme.muted.into()).key("message");
    let buttons = vec![
        act("quit-now", "Quit Now", Kind::Outline, Action::ConfirmQuit),
        act("cancel", "Cancel", Kind::Default, Action::CancelQuit).autofocus(),
    ];
    let card = alert(theme, "Quit DevRyan?", vec![detail], buttons)
        .key("confirm-quit")
        .role("alertdialog")
        .label("Quit DevRyan?")
        .w(520.0)
        .px(24.0)
        .py(24.0)
        .radius(12.0)
        .border(1.0, theme.border.into())
        .fill(theme.background.into())
        .modal_tx(false, move |state: &mut S, tx| ask(state, Request::Act(Action::CancelQuit), tx));
    col()
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .center()
        .fill(rune::Color::srgba_u8(0, 0, 0, 0x80))
        .child(card)
}

/// Over the page after an automatic restart, until the user has read it.
pub fn restarted<S: 'static>(loss: Loss, theme: &Theme, ask: Ask<S>) -> El {
    let words = format!("{} DevRyan started it again.", lost(loss));
    let words = text(words)
        .key("restarted")
        .role("status")
        .live_region(LiveRegion::Polite)
        .font(type_::BODY)
        .color(theme.foreground.into())
        .wrap()
        .shrink();
    let dismiss = act(theme, "dismiss", "Dismiss", Kind::Outline, ask, Request::Act(Action::DismissRestarted));
    let bar = row()
        .items_center()
        .justify_between()
        .gap(16.0)
        .w_full()
        .px(24.0)
        .py(8.0)
        .fill(theme.elevated.into());
    bar.child(words).child(dismiss)
}
