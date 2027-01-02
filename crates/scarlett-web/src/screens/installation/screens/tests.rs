use dioxus::prelude::*;
use std::rc::Rc;

use super::super::model::{
    CredentialMode, GithubOwner, GithubStrategy, GithubStrategyForm, GithubSummary,
    ObjectStoreProvider, SandboxProvider, ServerConfig, Session, State,
};
use super::*;

const FIXTURE_SECRET: &str = "fixture-credential";

#[component]
fn ScreenFixture(screen: InstallScreen, state: State) -> Element {
    let signal = Signal::new(state.clone());
    match screen {
        InstallScreen::Welcome => rsx! { WelcomeScreen { session: state.session.clone() } },
        InstallScreen::Server => rsx! {
            InstallLayout { screen, session: state.session.clone(),
                ServerScreen { state: signal, on_submit: |_| {} }
            }
        },
        InstallScreen::ObjectStore => rsx! {
            InstallLayout { screen, session: state.session.clone(),
                ObjectStoreScreen { state: signal, on_submit: |_| {} }
            }
        },
        InstallScreen::Sandbox => rsx! {
            InstallLayout { screen, session: state.session.clone(),
                SandboxScreen { state: signal, on_submit: |_| {} }
            }
        },
        InstallScreen::Llm => rsx! {
            InstallLayout { screen, session: state.session.clone(),
                LlmScreen { state: signal, on_submit: |_| {}, on_skip: |_| {} }
            }
        },
        InstallScreen::Github => rsx! {
            InstallLayout { screen, session: state.session.clone(),
                GithubScreen { state: signal, on_submit: |_| {} }
            }
        },
        InstallScreen::GithubDone => {
            rsx! { GithubDoneScreen { session: state.session.clone().unwrap_or_default() } }
        }
        InstallScreen::Review => rsx! {
            ReviewScreen {
                state: state.clone(),
                error: state.save_error.clone(),
                submitting: state.submitting,
                on_install: |_| {},
            }
        },
        InstallScreen::Finishing => rsx! { FinishingScreen { state: state.clone() } },
    }
}

#[derive(Clone)]
struct ScreenRequest {
    screen: InstallScreen,
    state: State,
}

#[derive(Clone, PartialEq, Routable)]
enum FixtureRoute {
    #[layout(FixtureLayout)]
    #[route("/")]
    FixturePage {},
}

#[component]
fn FixturePage() -> Element {
    rsx! {}
}

#[component]
fn FixtureLayout() -> Element {
    let request = use_context::<ScreenRequest>();
    rsx! { ScreenFixture { screen: request.screen, state: request.state } }
}

#[component]
fn ScreenRouterFixture(screen: InstallScreen, state: State) -> Element {
    use_context_provider(|| ScreenRequest { screen, state });
    rsx! {
        dioxus::router::components::HistoryProvider {
            history: move |_| {
                Rc::new(dioxus::history::MemoryHistory::with_initial_path("/"))
                    as Rc<dyn dioxus::history::History>
            },
            Router::<FixtureRoute> {}
        }
    }
}

fn render(screen: InstallScreen, state: State) -> String {
    let mut dom = VirtualDom::new_with_props(
        ScreenRouterFixture,
        ScreenRouterFixtureProps { screen, state },
    );
    dom.rebuild_in_place();
    dioxus_ssr::render(&dom)
}

fn ready() -> State {
    State {
        token: Some(FIXTURE_SECRET.into()),
        session: Some(Session::default()),
        ..State::default()
    }
}

#[test]
fn route_metadata_is_stable_and_covers_every_public_route() {
    for screen in [
        InstallScreen::Welcome,
        InstallScreen::Server,
        InstallScreen::ObjectStore,
        InstallScreen::Sandbox,
        InstallScreen::Llm,
        InstallScreen::Github,
        InstallScreen::GithubDone,
        InstallScreen::Review,
        InstallScreen::Finishing,
    ] {
        let route = metadata(screen);
        assert!(route.path.starts_with("/install/"));
        assert!(!route.test_id.is_empty());
        assert_eq!(route.screen, screen);
    }
    assert_eq!(metadata(InstallScreen::Server).step, Some(1));
    assert_eq!(metadata(InstallScreen::Review).step, Some(6));
    assert_eq!(metadata(InstallScreen::Welcome).step, None);
}

#[test]
fn welcome_screen_renders_all_six_steps_and_start_link() {
    let html = render(InstallScreen::Welcome, ready());
    assert!(html.contains("install-welcome"), "{html}");
    assert!(html.contains("Set up your Scarlett server"), "{html}");
    for title in [
        "Server URL",
        "Object store",
        "Sandbox",
        "LLMs",
        "GitHub",
        "Review",
    ] {
        assert!(html.contains(title), "missing {title}: {html}");
    }
    assert!(html.contains("Start setup"), "{html}");
    assert!(html.contains("/install/server"), "{html}");
}

#[test]
fn server_screen_renders_the_actual_public_url_control() {
    let html = render(InstallScreen::Server, ready());
    assert!(html.contains("install-server"), "{html}");
    assert!(html.contains("Canonical URL"), "{html}");
    assert!(html.contains("name=\"canonical_url\""), "{html}");
    assert!(html.contains("id=\"canonical_url\""), "{html}");
}

#[test]
fn object_store_screen_switches_between_disk_and_s3() {
    let local = render(InstallScreen::ObjectStore, ready());
    assert!(
        local.contains("name=\"object_store_local_root\""),
        "{local}"
    );
    let mut s3 = ready();
    s3.object_store.provider = ObjectStoreProvider::S3;
    s3.object_store.credential_mode = CredentialMode::AccessKey;
    let remote = render(InstallScreen::ObjectStore, s3);
    assert!(remote.contains("name=\"object_store_bucket\""), "{remote}");
    assert!(
        remote.contains("name=\"aws_secret_access_key\""),
        "{remote}"
    );
}

#[test]
fn sandbox_screen_renders_docker_and_daytona_workflows() {
    let docker = render(InstallScreen::Sandbox, ready());
    assert!(docker.contains("Allow local sandboxes"), "{docker}");
    assert!(docker.contains("/var/run/docker.sock"), "{docker}");
    let mut daytona = ready();
    daytona.sandbox.provider = SandboxProvider::Daytona;
    let remote = render(InstallScreen::Sandbox, daytona);
    assert!(remote.contains("name=\"daytona_api_key\""), "{remote}");
}

#[test]
fn llm_screen_renders_exactly_the_three_contract_providers() {
    let html = render(InstallScreen::Llm, ready());
    for id in ["anthropic", "openai", "gemini"] {
        assert!(
            html.contains(&format!("name=\"{id}\"")),
            "missing {id}: {html}"
        );
    }
    assert!(!html.contains("openrouter"), "{html}");
    assert!(html.contains("Skip LLM setup"), "{html}");
}

#[test]
fn github_screen_renders_token_and_app_owner_controls() {
    let mut github = ready();
    github.github.strategy = GithubStrategyForm::Token;
    let token = render(InstallScreen::Github, github.clone());
    assert!(token.contains("name=\"github_token\""), "{token}");
    github.github.strategy = GithubStrategyForm::App;
    github.canonical_url = "https://scarlett.example.com".into();
    github.github.owner = GithubOwner::Org {
        slug: "scarlett".into(),
    };
    let app = render(InstallScreen::Github, github);
    assert!(app.contains("name=\"github_org_slug\""), "{app}");
    assert!(app.contains("id=\"github_org_slug\""), "{app}");
    assert!(app.contains("placeholder=\"acme\""), "{app}");
    assert!(app.contains("name=\"github_allowed_username\""), "{app}");
    assert!(
        app.contains("After creating the app, GitHub will redirect back to"),
        "{app}"
    );
    assert!(app.contains("<code>https://scarlett.example.com</code>"), "{app}");
}

fn app_session(strategy: GithubStrategy) -> Session {
    Session {
        github: Some(GithubSummary {
            strategy,
            username: Some("octocat".into()),
            owner: Some(GithubOwner::Org {
                slug: "acme".into(),
            }),
            app_name: Some("Scarlett".into()),
            slug: Some("scarlett-app".into()),
            allowed_username: Some("octocat".into()),
        }),
        ..Session::default()
    }
}

#[test]
fn github_done_requires_app_strategy_and_shows_summary_rows() {
    let mut missing = ready();
    missing.session = Some(Session::default());
    assert!(render(InstallScreen::GithubDone, missing).is_empty());

    let mut token = ready();
    token.session = Some(app_session(GithubStrategy::Token));
    assert!(render(InstallScreen::GithubDone, token).is_empty());

    let mut app = ready();
    app.session = Some(app_session(GithubStrategy::App));
    let html = render(InstallScreen::GithubDone, app);
    assert!(html.contains("install-github-done"), "{html}");
    assert!(html.contains("GitHub App connected"), "{html}");
    assert!(html.contains("@acme (organization)"), "{html}");
    assert!(html.contains("scarlett-app"), "{html}");
    assert!(html.contains("Continue to review"), "{html}");

    let mut no_owner = app_session(GithubStrategy::App);
    no_owner.github.as_mut().unwrap().owner = None;
    let mut state = ready();
    state.session = Some(no_owner);
    let html = render(InstallScreen::GithubDone, state);
    assert!(html.contains("Personal account"), "{html}");
    assert!(!html.contains("Step 1 of 6"), "{html}");
}

#[test]
fn review_screen_shows_consumer_state_and_install_action() {
    let mut review = ready();
    review.session.as_mut().unwrap().server = Some(ServerConfig {
        canonical_url: "https://scarlett.example.com".into(),
    });
    let html = render(InstallScreen::Review, review);
    assert!(html.contains("install-review"), "{html}");
    assert!(html.contains("https://scarlett.example.com"), "{html}");
    assert!(html.contains("Copy server URL"), "{html}");
    assert!(html.contains("Review and install"), "{html}");

    let mut failed = ready();
    failed.save_error = Some("Setup token was rejected".into());
    failed.submitting = true;
    let html = render(InstallScreen::Review, failed);
    assert!(html.contains("Setup token was rejected"), "{html}");
    assert!(html.contains("Installing"), "{html}");
    assert!(html.contains("disabled"), "{html}");
}

#[test]
fn finishing_screen_polls_and_times_out_with_manual_instructions() {
    assert!(render(InstallScreen::Finishing, ready()).is_empty());
    let mut state = ready();
    state.finish = Some(
        serde_json::from_value(serde_json::json!({
            "status": "completing",
            "restart_url": "https://scarlett.example.com",
            "dev_token": FIXTURE_SECRET,
        }))
        .unwrap(),
    );
    let html = render(InstallScreen::Finishing, state.clone());
    assert!(html.contains("Finishing up"), "{html}");
    assert!(html.contains("Polling"), "{html}");
    assert!(html.contains("/health"), "{html}");
    assert!(!html.contains(FIXTURE_SECRET), "{html}");
    state.timed_out = true;
    let timed_out = render(InstallScreen::Finishing, state);
    assert!(timed_out.contains("Install complete"), "{timed_out}");
    assert!(timed_out.contains("scarlett server start"), "{timed_out}");
    assert!(!timed_out.contains("Step 1 of 6"), "{timed_out}");
}

#[test]
fn stepper_links_only_completed_and_current_steps() {
    let mut state = ready();
    state.session.as_mut().unwrap().completed_steps = vec!["server".into()];
    let html = render(InstallScreen::Sandbox, state);
    assert!(html.contains("href=\"/install/server\""), "{html}");
    assert!(html.contains("href=\"/install/object-store\""), "{html}");
    assert!(html.contains("href=\"/install/sandbox\""), "{html}");
    assert!(!html.contains("href=\"/install/llm\""), "{html}");
    assert!(!html.contains("href=\"/install/github\""), "{html}");
    assert!(html.contains("aria-disabled=\"true\""), "{html}");
}

#[test]
fn invalid_fields_have_matching_focus_targets() {
    let html = render(InstallScreen::Server, ready());
    assert!(html.contains("id=\"canonical_url\""), "{html}");
    let mut state = ready();
    state.object_store.provider = ObjectStoreProvider::S3;
    let html = render(InstallScreen::ObjectStore, state);
    assert!(html.contains("id=\"object_store_bucket\""), "{html}");
    assert!(html.contains("id=\"object_store_region\""), "{html}");
}

#[test]
fn screen_fixtures_never_render_the_session_credential() {
    for screen in [
        InstallScreen::Welcome,
        InstallScreen::Server,
        InstallScreen::ObjectStore,
        InstallScreen::Sandbox,
        InstallScreen::Llm,
        InstallScreen::Github,
        InstallScreen::GithubDone,
        InstallScreen::Review,
        InstallScreen::Finishing,
    ] {
        let html = render(screen, ready());
        assert!(!html.contains(FIXTURE_SECRET), "{screen:?}: {html}");
        assert!(!html.contains("token="), "{screen:?}: {html}");
    }
}

#[test]
fn pending_screen_disables_submission() {
    let mut pending = ready();
    pending.submitting = true;
    let html = render(InstallScreen::Server, pending);
    assert!(html.contains("Saving..."), "{html}");
    assert!(html.contains("disabled"), "{html}");
}
