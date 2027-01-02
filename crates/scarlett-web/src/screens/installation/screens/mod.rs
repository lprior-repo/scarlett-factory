mod credentials;
mod forms;
mod layout;
mod summary;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod route_tests;

pub use credentials::{GithubScreen, LlmScreen};
pub use forms::{ObjectStoreScreen, SandboxScreen, ServerScreen};
pub use layout::{InstallLayout, SessionLoading, StepPanel, Stepper, TokenEntryScreen, metadata};
pub use summary::{FinishingScreen, GithubDoneScreen, Redirect, ReviewScreen, WelcomeScreen};

use dioxus::prelude::*;

use super::InstallScreen;
use super::client::{HttpInstallClient, InstallClient};
use super::controller::{InstallController, RouterNav};
use super::model::State;
use std::rc::Rc;

static INSTALL_STATE: GlobalSignal<State> = Signal::global(State::default);

#[derive(Clone)]
pub struct InstallServices {
    pub client: std::rc::Rc<dyn InstallClient>,
}

impl Default for InstallServices {
    fn default() -> Self {
        Self {
            client: std::rc::Rc::new(HttpInstallClient),
        }
    }
}

pub fn provide_install_state() -> InstallController {
    if let Some(existing) = try_use_context::<InstallController>() {
        return existing;
    }
    let services = try_use_context::<InstallServices>().unwrap_or_default();
    let controller = InstallController::new(
        INSTALL_STATE.signal(),
        services.client,
        Rc::new(RouterNav(use_navigator())),
    );
    use_context_provider(|| controller.clone());
    controller
}

#[component]
pub fn InstallApp(screen: InstallScreen) -> Element {
    let controller = provide_install_state();
    let initializer = controller.clone();
    use_effect(move || initializer.clone().initialize());
    let poller = controller.clone();
    use_effect(move || {
        if screen == InstallScreen::Finishing && poller.state.peek().finish.is_some() {
            poller.clone().start_health_polling();
        }
    });
    rsx! { InstallScreenView { screen: screen } }
}

#[component]
pub fn InstallScreenView(screen: InstallScreen) -> Element {
    let mut controller = provide_install_state();
    let snapshot = controller.state.read().clone();
    if snapshot.token.is_none() || snapshot.session_error.is_some() {
        let submit_controller = controller.clone();
        return rsx! {
            TokenEntryScreen {
                manual_token: snapshot.manual_token.clone(),
                error: snapshot.session_error.clone(),
                on_change: move |value| controller.state.write().manual_token = value,
                on_submit: move |_| submit_controller.clone().submit_manual_token(),
            }
        };
    }
    let Some(session) = snapshot.session.clone() else {
        return rsx! { SessionLoading { test_id: metadata(screen).test_id.to_owned() } };
    };
    if snapshot.finish.is_some() && screen != InstallScreen::Finishing {
        return rsx! { Redirect { to: "/install/finishing" } };
    }
    match screen {
        InstallScreen::Welcome => rsx! { WelcomeScreen { session: Some(session) } },
        InstallScreen::Server => rsx! {
            InstallLayout { screen: screen, session: Some(session),
                ServerScreen {
                    state: controller.state,
                    on_submit: move |_| controller.clone().submit_current(screen),
                }
            }
        },
        InstallScreen::ObjectStore => rsx! {
            InstallLayout { screen: screen, session: Some(session),
                ObjectStoreScreen {
                    state: controller.state,
                    on_submit: move |_| controller.clone().submit_current(screen),
                }
            }
        },
        InstallScreen::Sandbox => rsx! {
            InstallLayout { screen: screen, session: Some(session),
                SandboxScreen {
                    state: controller.state,
                    on_submit: move |_| controller.clone().submit_current(screen),
                }
            }
        },
        InstallScreen::Llm => {
            let submit_controller = controller.clone();
            let skip_controller = controller.clone();
            rsx! {
                InstallLayout { screen: screen, session: Some(session),
                    LlmScreen {
                        state: controller.state,
                        on_submit: move |_| submit_controller.clone().submit_current(screen),
                        on_skip: move |_| skip_controller.clone().skip_llm(),
                    }
                }
            }
        }
        InstallScreen::Github => rsx! {
            InstallLayout { screen: screen, session: Some(session),
                GithubScreen {
                    state: controller.state,
                    on_submit: move |_| controller.clone().submit_current(screen),
                }
            }
        },
        InstallScreen::GithubDone => rsx! { GithubDoneScreen { session: session.clone() } },
        InstallScreen::Review => rsx! {
            ReviewScreen {
                state: snapshot.clone(),
                error: snapshot.save_error.clone(),
                submitting: snapshot.submitting,
                on_install: move |_| controller.clone().submit_finish(),
            }
        },
        InstallScreen::Finishing => rsx! { FinishingScreen { state: snapshot.clone() } },
    }
}
