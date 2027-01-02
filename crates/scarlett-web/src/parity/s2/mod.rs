pub mod client;
pub mod controller;
#[cfg(test)]
mod controller_tests;
pub mod model;
pub mod screens;
pub mod ui;

pub use client::{ClientError, Health, HttpInstallClient, InstallClient};
pub use controller::{
    InstallController, InstallNav, RouterNav, StepAction, StepKind, StepOutcome, execute_step,
};
pub use model::State;
pub use screens::{InstallApp, InstallScreenView, InstallServices};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InstallScreen {
    Welcome,
    Server,
    ObjectStore,
    Sandbox,
    Llm,
    Github,
    GithubDone,
    Review,
    Finishing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouteMetadata {
    pub path: &'static str,
    pub screen: InstallScreen,
    pub test_id: &'static str,
    pub step: Option<usize>,
}

const WELCOME_ROUTE: RouteMetadata = RouteMetadata {
    path: "/install/welcome",
    screen: InstallScreen::Welcome,
    test_id: "install-welcome",
    step: None,
};
const SERVER_ROUTE: RouteMetadata = RouteMetadata {
    path: "/install/server",
    screen: InstallScreen::Server,
    test_id: "install-server",
    step: Some(1),
};
const OBJECT_STORE_ROUTE: RouteMetadata = RouteMetadata {
    path: "/install/object-store",
    screen: InstallScreen::ObjectStore,
    test_id: "install-object-store",
    step: Some(2),
};
const SANDBOX_ROUTE: RouteMetadata = RouteMetadata {
    path: "/install/sandbox",
    screen: InstallScreen::Sandbox,
    test_id: "install-sandbox",
    step: Some(3),
};
const LLM_ROUTE: RouteMetadata = RouteMetadata {
    path: "/install/llm",
    screen: InstallScreen::Llm,
    test_id: "install-llm",
    step: Some(4),
};
const GITHUB_ROUTE: RouteMetadata = RouteMetadata {
    path: "/install/github",
    screen: InstallScreen::Github,
    test_id: "install-github",
    step: Some(5),
};
const GITHUB_DONE_ROUTE: RouteMetadata = RouteMetadata {
    path: "/install/github/done",
    screen: InstallScreen::GithubDone,
    test_id: "install-github-done",
    step: Some(5),
};
const REVIEW_ROUTE: RouteMetadata = RouteMetadata {
    path: "/install/review",
    screen: InstallScreen::Review,
    test_id: "install-review",
    step: Some(6),
};
const FINISHING_ROUTE: RouteMetadata = RouteMetadata {
    path: "/install/finishing",
    screen: InstallScreen::Finishing,
    test_id: "install-finishing",
    step: None,
};

pub const ROUTES: [RouteMetadata; 9] = [
    WELCOME_ROUTE,
    SERVER_ROUTE,
    OBJECT_STORE_ROUTE,
    SANDBOX_ROUTE,
    LLM_ROUTE,
    GITHUB_ROUTE,
    GITHUB_DONE_ROUTE,
    REVIEW_ROUTE,
    FINISHING_ROUTE,
];

pub const TOKEN_GATE: RouteMetadata = RouteMetadata {
    path: "/install",
    screen: InstallScreen::Welcome,
    test_id: "install-token-gate",
    step: None,
};

pub const STEPS: [(&str, &str, &str); 6] = [
    ("Server", "Server", "/install/server"),
    ("Storage", "Object store", "/install/object-store"),
    ("Sandbox", "Sandbox", "/install/sandbox"),
    ("LLMs", "LLM credentials", "/install/llm"),
    ("GitHub", "GitHub", "/install/github"),
    ("Review", "Review", "/install/review"),
];

#[derive(Clone)]
pub struct Registration {
    pub routes: &'static [RouteMetadata],
    pub token_gate: RouteMetadata,
    pub root_redirect: &'static str,
    pub stylesheet: &'static str,
}

pub fn registration() -> Registration {
    Registration {
        routes: &ROUTES,
        token_gate: TOKEN_GATE,
        root_redirect: "/install/welcome",
        stylesheet: ui::INSTALL_CSS,
    }
}

pub fn route_for_screen(screen: InstallScreen) -> RouteMetadata {
    match screen {
        InstallScreen::Welcome => WELCOME_ROUTE,
        InstallScreen::Server => SERVER_ROUTE,
        InstallScreen::ObjectStore => OBJECT_STORE_ROUTE,
        InstallScreen::Sandbox => SANDBOX_ROUTE,
        InstallScreen::Llm => LLM_ROUTE,
        InstallScreen::Github => GITHUB_ROUTE,
        InstallScreen::GithubDone => GITHUB_DONE_ROUTE,
        InstallScreen::Review => REVIEW_ROUTE,
        InstallScreen::Finishing => FINISHING_ROUTE,
    }
}

pub fn route_for_path(path: &str) -> Option<RouteMetadata> {
    let path = path.split(['?', '#']).next().unwrap_or(path);
    ROUTES.iter().copied().find(|route| route.path == path)
}

pub fn next_path(current: InstallScreen) -> Option<&'static str> {
    match current {
        InstallScreen::Welcome => Some("/install/server"),
        InstallScreen::Server => Some("/install/object-store"),
        InstallScreen::ObjectStore => Some("/install/sandbox"),
        InstallScreen::Sandbox => Some("/install/llm"),
        InstallScreen::Llm => Some("/install/github"),
        InstallScreen::Github | InstallScreen::GithubDone => Some("/install/review"),
        InstallScreen::Review => Some("/install/finishing"),
        InstallScreen::Finishing => None,
    }
}

pub fn back_path(current: InstallScreen) -> Option<&'static str> {
    match current {
        InstallScreen::Welcome | InstallScreen::Finishing => None,
        InstallScreen::Server => Some("/install/welcome"),
        InstallScreen::ObjectStore => Some("/install/server"),
        InstallScreen::Sandbox => Some("/install/object-store"),
        InstallScreen::Llm => Some("/install/sandbox"),
        InstallScreen::Github => Some("/install/llm"),
        InstallScreen::GithubDone | InstallScreen::Review => Some("/install/github"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_contains_all_nine_screens_and_local_redirects() {
        let registration = registration();
        assert_eq!(registration.routes.len(), 9);
        assert_eq!(registration.root_redirect, "/install/welcome");
        assert_eq!(
            route_for_path("/install/github/done?token=value")
                .unwrap()
                .screen,
            InstallScreen::GithubDone
        );
        assert_eq!(
            route_for_path("/install/github").unwrap().path,
            "/install/github"
        );
        assert_eq!(route_for_path("/unknown"), None);
        assert_eq!(next_path(InstallScreen::Review), Some("/install/finishing"));
        assert_eq!(back_path(InstallScreen::Welcome), None);
        assert!(
            registration
                .routes
                .iter()
                .all(|route| route.path.starts_with("/install/"))
        );
    }
}
