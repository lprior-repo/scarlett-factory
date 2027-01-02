use std::rc::Rc;

use dioxus::prelude::*;

use crate::routes::Route;

#[component]
fn InstallRouteFixture() -> Element {
    rsx! {
        dioxus::router::components::HistoryProvider {
            history: move |_| Rc::new(dioxus::history::MemoryHistory::with_initial_path("/install")) as Rc<dyn dioxus::history::History>,
            Router::<Route> {}
        }
    }
}

#[test]
fn install_route_renders_token_entry_controls() {
    let mut dom = VirtualDom::new(InstallRouteFixture);
    dom.rebuild_in_place();
    let html = dioxus_ssr::render(&dom);
    for expected in [
        "install-token-gate",
        "Finish configuring this Scarlett server",
        "id=\"install_token\"",
        "name=\"install_token\"",
        "Continue",
    ] {
        assert!(html.contains(expected), "missing {expected}: {html}");
    }
}
