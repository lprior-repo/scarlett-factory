use dioxus::prelude::*;

macro_rules! icons {
    ($($name:ident => $path:literal,)*) => {
        #[derive(Clone, Copy, PartialEq)]
        pub(crate) enum Icon {
            $($name,)*
        }

        impl Icon {
            const fn path(self) -> &'static str {
                match self {
                    $(Self::$name => $path,)*
                }
            }

            pub(crate) fn draw(self) -> Element {
                rsx! {
                    svg {
                        class: "icon", view_box: "0 0 24 24", fill: "none", stroke: "currentColor",
                        stroke_width: "1.8", stroke_linecap: "round", stroke_linejoin: "round",
                        "aria-hidden": "true",
                        path { d: self.path() }
                    }
                }
            }
        }
    };
}

icons! {
    Add => "M12 4v16M4 12h16",
    Agent => "M4 7h16v13H4zM12 3v4M9 12v2M15 12v2M2 12h2m16 0h2",
    Attention => "M5 10a7 7 0 0 1 14 0v4l2 3H3l2-3zM10 21h4",
    Audit => "M3 4v6h6M3 10a9 9 0 1 1 1 7M12 7v5l3 2",
    Book => "M12 6Q7 3 2 5v14q5-2 10 1 5-3 10-1V5q-5-2-10 1v14",
    Build => "M14 2 4 14h7l-1 8 10-13h-7z",
    Calendar => "M3 5h18v16H3zM3 10h18M8 3v4M16 3v4",
    Cancel => "M6 6l12 12M6 18 18 6",
    Data => "M4 6a8 3 0 1 0 16 0 8 3 0 1 0-16 0v12a8 3 0 0 0 16 0V6M4 12a8 3 0 0 0 16 0",
    Done => "M4 12l5 5L20 6",
    Factory => "M3 21V4h10v17M13 10h8v11H3M7 8h2M7 12h2M7 16h2",
    Fleet => "M3 4h18v6H3zM3 14h18v6H3zM7 7h1M7 17h1",
    Intake => "M3 13l4-9h10l4 9v7H3zM3 13h5l2 3h4l2-3h5",
    Item => "M5 3h10l4 4v14H5zM14 3v5h5M9 12h6M9 16h4",
    List => "M3 5h1m4 0h13M3 12h1m4 0h13M3 19h1m4 0h13",
    Menu => "M3 6h18M3 12h18M3 18h18",
    Operations => "M2 12h5l3-9 4 18 3-9h5",
    Plan => "M8 5H4v16h16V5h-4M8 3h8v5H8zM8 12h8M8 16h5",
    Refresh => "M21 4v6h-6m6 0a9 9 0 1 0-1 7",
    Review => "M2 12q10-16 20 0-10 16-20 0M9 12a3 3 0 1 0 6 0 3 3 0 1 0-6 0",
    Routing => "M5 20v-5a5 5 0 0 1 5-5h9m-4-4 4 4-4 4M5 4v4",
    Search => "M17 10a7 7 0 1 0-14 0 7 7 0 1 0 14 0M15 15l6 6",
    Sessions => "M3 4h18v13H9l-6 4z",
    Settings => "M12 2l9 5v10l-9 5-9-5V7zM8 12a4 4 0 1 0 8 0 4 4 0 1 0-8 0",
    Sliders => "M3 7h4m6 0h8M3 17h9m6 0h3M7 4h6v6H7zM12 14h6v6h-6z",
    Switch => "M8 9l4-4 4 4M8 15l4 4 4-4",
    Warning => "M12 3 2 20h20zM12 10v5M12 18h.01",
    Work => "M3 4h18v16H3zM9 4v16M15 4v16",
    Workflow => "M3 3h7v7H3zM14 14h7v7h-7zM6 10v7h8",
}
