use super::*;

const FAILURE: (&str, &str) = ("bundle_rebind_failed", "The bundle does not verify");

/// The app after `events`, a second apart, and the last event's effects.
fn after(events: impl IntoIterator<Item = Event>) -> (Lifecycle, Vec<Effect>) {
    let mut app = Lifecycle::default();
    let mut effects = vec![];
    for (at, event) in events.into_iter().enumerate() {
        effects = app.step(Duration::from_secs(at as u64), event);
    }
    (app, effects)
}

fn run(number: u64, fact: Fact) -> Event {
    Event::Backend(Run(number), fact)
}

fn user(action: Action) -> Event {
    Event::User(action)
}

fn held(can_resume: bool) -> Fact {
    Fact::Held(Held { revision: 7, can_resume })
}

fn failure() -> Failure {
    Failure::new(FAILURE.0, FAILURE.1)
}

#[test]
fn a_start_shows_its_progress_and_opens() {
    let (mut app, effects) = after([Event::Launch]);
    assert_eq!(effects, [Effect::Start(Run(1))]);
    for progress in [Progress::Phase("application_import".into()), Progress::SigningIn] {
        assert_eq!(app.step(Duration::ZERO, run(1, Fact::Progress(progress.clone()))), []);
        assert_eq!(
            *app.state(),
            State::Starting {
                run: Run(1),
                progress,
                after: None,
                long: false
            }
        );
    }
    app.step(Duration::ZERO, run(1, Fact::Ready));
    assert_eq!(
        *app.state(),
        State::Running {
            run: Run(1),
            restarted: None,
            quitting: None
        }
    );
}

#[test]
fn a_failed_start_waits_for_the_user_who_can_try_again_or_quit() {
    let (mut app, effects) = after([Event::Launch, run(1, Fact::StartFailed(failure()))]);
    assert_eq!((app.state(), effects), (&State::Failed(failure()), vec![]));
    assert_eq!(app.step(Duration::ZERO, user(Action::Retry)), [Effect::Start(Run(2))]);
    app.step(Duration::ZERO, run(2, Fact::StartFailed(failure())));
    assert_eq!(app.step(Duration::ZERO, user(Action::Quit)), [Effect::Quit]);
}

#[test]
fn each_kind_of_trouble_is_known_by_its_code() {
    assert_eq!(Failure::new("runtime_service_owner_exists", "").trouble(), Trouble::DataInUse);
    assert_eq!(Failure::new("bundle_reboot_required", "").trouble(), Trouble::RestartComputer);
    assert_eq!(failure().trouble(), Trouble::Start);
}

#[test]
fn a_lost_backend_starts_again_at_once_and_says_so_until_the_user_has_seen_it() {
    for loss in [Loss::Server, Loss::Edge] {
        let (mut app, effects) = after([Event::Launch, run(1, Fact::Ready), run(1, Fact::Lost(loss))]);
        assert_eq!(effects, [Effect::Start(Run(2))]);
        assert!(matches!(app.state(), State::Starting { after, .. } if *after == Some(loss)));
        app.step(Duration::ZERO, run(2, Fact::Ready));
        assert_eq!(
            *app.state(),
            State::Running {
                run: Run(2),
                restarted: Some(loss),
                quitting: None
            }
        );
        app.step(Duration::ZERO, user(Action::DismissRestarted));
        assert_eq!(
            *app.state(),
            State::Running {
                run: Run(2),
                restarted: None,
                quitting: None
            }
        );
    }
}

#[test]
fn an_end_nobody_asked_for_is_a_loss() {
    let (_, effects) = after([Event::Launch, run(1, Fact::Ready), run(1, Fact::Ended)]);
    assert_eq!(effects, [Effect::Start(Run(2))]);
}

#[test]
fn a_backend_lost_again_and_again_is_not_started_for_ever() {
    let lost = |number| run(number, Fact::Lost(Loss::Server));
    let (mut app, effects) = after([Event::Launch, lost(1), lost(2), lost(3)]);
    assert_eq!(effects, []);
    assert!(matches!(app.state(), State::Failed(failure) if failure.code == LOST_REPEATEDLY));
    // The user's own try counts from the beginning.
    assert_eq!(app.step(Duration::from_secs(5), user(Action::Retry)), [Effect::Start(Run(4))]);
    assert_eq!(app.step(Duration::from_secs(6), lost(4)), [Effect::Start(Run(5))]);
}

#[test]
fn losses_far_apart_never_add_up() {
    let mut app = after([Event::Launch]).0;
    for number in 1..20 {
        let at = LOSS_WINDOW * number as u32;
        assert_eq!(app.step(at, run(number, Fact::Lost(Loss::Edge))), [Effect::Start(Run(number + 1))]);
    }
}

#[test]
fn a_fact_of_an_earlier_run_changes_nothing() {
    let (mut app, _) = after([Event::Launch, run(1, Fact::Lost(Loss::Edge))]);
    for fact in [Fact::Ready, Fact::Ended, Fact::Lost(Loss::Server), Fact::StartFailed(failure()), held(true)] {
        assert_eq!(app.step(Duration::ZERO, run(1, fact)), []);
        assert!(matches!(app.state(), State::Starting { run: Run(2), .. }));
    }
}

#[test]
fn a_held_start_resumes_only_after_the_second_yes_and_then_starts_again() {
    let (mut app, _) = after([Event::Launch, run(1, held(true))]);
    let mut go = |event| app.step(Duration::ZERO, event);
    assert_eq!(go(user(Action::ConfirmResume)), [], "nothing was asked yet");
    assert_eq!(go(user(Action::AskResume)), []);
    assert_eq!(go(user(Action::CancelResume)), []);
    assert_eq!(go(user(Action::ConfirmResume)), [], "it was cancelled");
    go(user(Action::AskResume));
    assert_eq!(go(user(Action::ConfirmResume)), [Effect::Resume(Run(1), 7)]);
    assert_eq!(go(user(Action::ConfirmResume)), [], "once");
    assert_eq!(go(user(Action::Retry)), [], "not while it resumes");
    assert_eq!(go(run(1, Fact::Resumed)), [Effect::Stop(Run(1))]);
    assert_eq!(go(run(1, Fact::Ended)), [Effect::Start(Run(2))]);
}

#[test]
fn a_held_start_that_cannot_resume_or_is_refused_still_has_a_way_on() {
    let (mut app, _) = after([Event::Launch, run(1, held(false)), user(Action::AskResume)]);
    assert!(matches!(app.state(), State::Held { consent: Consent::Open, .. }));
    assert_eq!(app.step(Duration::ZERO, user(Action::Retry)), [Effect::Stop(Run(1))]);

    let resume = [user(Action::AskResume), user(Action::ConfirmResume), run(1, Fact::ResumeRefused(failure()))];
    let (mut app, _) = after([Event::Launch, run(1, held(true))].into_iter().chain(resume));
    assert!(matches!(app.state(), State::Held { consent: Consent::Refused(refused), .. } if *refused == failure()));
    app.step(Duration::ZERO, user(Action::AskResume));
    assert!(matches!(
        app.state(),
        State::Held {
            consent: Consent::Confirming,
            ..
        }
    ));
}

#[test]
fn a_quit_stops_the_backend_first_from_every_state_that_has_one() {
    for (action, facts) in [(Action::Quit, vec![]), (Action::Quit, vec![held(true)]), (Action::Stop, vec![Fact::Ready])] {
        let events = [Event::Launch].into_iter().chain(facts.into_iter().map(|fact| run(1, fact)));
        let (mut app, _) = after(events);
        assert_eq!(app.step(Duration::ZERO, user(action)), [Effect::Stop(Run(1))]);
        assert_eq!(app.step(Duration::ZERO, run(1, Fact::Ready)), [], "too late");
        for end in [Fact::Ended, Fact::Lost(Loss::Server), Fact::StartFailed(failure())] {
            let mut app = Lifecycle {
                state: app.state.clone(),
                last: Run(1),
                ..Lifecycle::default()
            };
            assert_eq!(app.step(Duration::ZERO, run(1, end)), [Effect::Quit]);
        }
    }
}

#[test]
fn a_second_quit_does_not_wait() {
    let (mut app, effects) = after([Event::Launch, user(Action::Quit), user(Action::Quit)]);
    assert_eq!(effects, [Effect::Abandon(Run(1)), Effect::Quit]);
    assert_eq!(app.step(Duration::ZERO, user(Action::Quit)), [], "once");
}

#[test]
fn a_restart_the_server_asks_for_is_no_loss_and_a_quit_during_it_wins() {
    let restart = [Event::Launch, run(1, Fact::Ready), run(1, Fact::RestartAsked)];
    let (mut app, effects) = after(restart.clone());
    assert_eq!(effects, [Effect::Stop(Run(1))]);
    assert_eq!(app.step(Duration::ZERO, run(1, Fact::Ended)), [Effect::Start(Run(2))]);
    assert!(matches!(app.state(), State::Starting { after: None, .. }));

    let (mut app, _) = after(restart);
    assert_eq!(app.step(Duration::ZERO, user(Action::Quit)), []);
    assert_eq!(app.step(Duration::ZERO, run(1, Fact::Ended)), [Effect::Quit]);
}

/// A running app whose user wants out, and the effect of that.
fn quitting() -> (Lifecycle, Vec<Effect>) {
    after([Event::Launch, run(1, Fact::Ready), user(Action::Quit)])
}

const RISK: QuitRisk = QuitRisk {
    tunnel: true,
    running: None,
    pending: None,
    unverified: false,
};

#[test]
fn a_running_app_quits_at_once_if_nothing_would_be_interrupted() {
    let (mut app, effects) = quitting();
    assert_eq!(effects, [Effect::CheckQuit(Run(1))]);
    assert_eq!(app.step(Duration::ZERO, user(Action::Quit)), [], "asked once");
    assert_eq!(app.step(Duration::ZERO, user(Action::ConfirmQuit)), [], "there is nothing to confirm yet");
    assert_eq!(app.step(Duration::ZERO, run(1, Fact::QuitRisk(QuitRisk::default()))), [Effect::Stop(Run(1))]);
}

#[test]
fn work_that_would_be_interrupted_is_asked_about() {
    let asked = || {
        let mut app = quitting().0;
        assert_eq!(app.step(Duration::ZERO, run(1, Fact::QuitRisk(RISK))), []);
        assert!(matches!(app.state(), State::Running { quitting: Some(Quitting::Confirming(risk)), .. } if *risk == RISK));
        assert_eq!(app.step(Duration::ZERO, user(Action::Quit)), [], "the question is there");
        app
    };
    assert_eq!(asked().step(Duration::ZERO, user(Action::ConfirmQuit)), [Effect::Stop(Run(1))]);
    // Whoever is told to end does not ask.
    assert_eq!(asked().step(Duration::ZERO, user(Action::Stop)), [Effect::Stop(Run(1))]);
    // A restart meanwhile takes the question with it.
    assert_eq!(asked().step(Duration::ZERO, run(1, Fact::Lost(Loss::Edge))), [Effect::Start(Run(2))]);

    let mut app = asked();
    assert_eq!(app.step(Duration::ZERO, user(Action::CancelQuit)), []);
    assert!(matches!(app.state(), State::Running { quitting: None, .. }));
    assert_eq!(app.step(Duration::ZERO, user(Action::Quit)), [Effect::CheckQuit(Run(1))]);
}

#[test]
fn an_answer_nobody_waits_for_asks_nothing() {
    let (mut app, _) = quitting();
    app.step(Duration::ZERO, user(Action::CancelQuit));
    app.step(Duration::ZERO, run(1, Fact::QuitRisk(RISK)));
    assert!(matches!(app.state(), State::Running { quitting: None, .. }));
}

#[test]
fn a_backend_that_goes_while_it_is_asked_leaves_nothing_to_interrupt() {
    assert_eq!(quitting().0.step(Duration::ZERO, run(1, Fact::Lost(Loss::Server))), [Effect::Quit]);
    assert_eq!(quitting().0.step(Duration::ZERO, run(1, Fact::RestartAsked)), [Effect::Stop(Run(1))]);
}

#[test]
fn a_start_that_says_nothing_new_for_a_minute_is_told_until_it_goes_on() {
    let long = |app: &Lifecycle| matches!(app.state(), State::Starting { long: true, .. });
    let (mut app, _) = after([Event::Launch]);
    let phase = |name: &str| run(1, Fact::Progress(Progress::Phase(name.into())));
    assert_eq!(app.due(), Some(START_PATIENCE));
    app.step(Duration::from_secs(50), phase("bundle_data_copy"));
    app.step(Duration::from_secs(61), Event::Look);
    assert!(!long(&app), "it went on eleven seconds ago");
    assert_eq!(app.due(), Some(Duration::from_secs(110)));
    app.step(Duration::from_secs(110), Event::Look);
    assert!(long(&app) && app.due().is_none());
    app.step(Duration::from_secs(120), phase("bundle_selection"));
    assert!(!long(&app));
    app.step(Duration::from_secs(180), Event::Look);
    assert!(long(&app));
    assert_eq!(app.step(Duration::from_secs(181), user(Action::Quit)), [Effect::Stop(Run(1))]);

    // Each start has its own minute, and what does not start has none.
    let (mut app, _) = after([Event::Launch, run(1, Fact::Ready)]);
    assert_eq!(app.due(), None);
    app.step(Duration::from_secs(500), run(1, Fact::Lost(Loss::Edge)));
    app.step(Duration::from_secs(501), Event::Look);
    assert!(!long(&app));
}
