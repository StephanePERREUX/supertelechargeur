//! Toolbar icons, drawn for this project as small inline SVGs.

use iced::widget::svg::Handle;

macro_rules! icon {
    ($name:ident, $color:literal, $body:literal) => {
        pub fn $name() -> Handle {
            Handle::from_memory(
                concat!(
                    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke=""#,
                    $color,
                    r#"" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round">"#,
                    $body,
                    "</svg>"
                )
                .as_bytes(),
            )
        }
    };
}

icon!(add, "#2e9e5b", r#"<path d="M12 4v16M4 12h16"/>"#);
icon!(
    resume,
    "#2f6fd6",
    r#"<circle cx="12" cy="12" r="9"/><path d="M10 8.5v7l6-3.5z"/>"#
);
icon!(
    stop,
    "#d0672a",
    r#"<circle cx="12" cy="12" r="9"/><rect x="9" y="9" width="6" height="6" rx="1"/>"#
);
icon!(
    stop_all,
    "#c0392b",
    r#"<rect x="4" y="4" width="16" height="16" rx="3"/><path d="M10 9v6M14 9v6"/>"#
);
icon!(
    delete,
    "#6b7280",
    r#"<path d="M4 7h16M10 4h4M6.5 7l1 13h9l1-13M10 11v5M14 11v5"/>"#
);
icon!(
    delete_completed,
    "#8e44ad",
    r#"<path d="M4 7h16M10 4h4M6.5 7l1 13h9l1-13M9.5 13.5l2 2 3.5-4"/>"#
);
icon!(
    options,
    "#4b5fc4",
    r#"<path d="M4 7h9M17 7h3M4 12h3M11 12h9M4 17h11M19 17h1"/><circle cx="15" cy="7" r="2"/><circle cx="9" cy="12" r="2"/><circle cx="17" cy="17" r="2"/>"#
);
