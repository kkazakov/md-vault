//! Single-stroke icons for the vault and editing tools. Handles are shared by all rows.
use crate::Message;
use iced::widget::svg;
use iced::{Color, Element};
use std::sync::LazyLock;

macro_rules! icons {
    ($($name:ident: $path:literal),+ $(,)?) => {
        #[derive(Clone, Copy)]
        pub(super) enum Icon { $($name),+ }
        impl Icon {
            fn handle(self) -> svg::Handle {
                match self { $(Self::$name => {
                    static HANDLE: LazyLock<svg::Handle> = LazyLock::new(|| {
                        svg::Handle::from_memory(concat!(
                            r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24"><path fill="none" stroke="black" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round" d=""#,
                            $path, r#""/></svg>"#
                        ).as_bytes())
                    });
                    HANDLE.clone()
                }),+ }
            }
        }
    };
}

icons! {
    Open: "M3 19V6a2 2 0 0 1 2-2h5l3 3h6a2 2 0 0 1 2 2M3 19l3-8h16l-3 9H4a1 1 0 0 1-1-1Z",
    Folder: "M2 7a2 2 0 0 1 2-2h6l2 2h8a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2Z",
    NewFolder: "M2 7a2 2 0 0 1 2-2h6l2 2h8a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2ZM9 13.5h6M12 10.5v6",
    Note: "M5 4a1 1 0 0 1 1-1h8l5 5v12a1 1 0 0 1-1 1H6a1 1 0 0 1-1-1ZM14 3v5h5M9 12h6M9 16h4",
    Html: "M8 7l-6 5 6 5m8-10 6 5-6 5M14 4l-4 16",
    NewNote: "M5 4a1 1 0 0 1 1-1h8l5 5v12a1 1 0 0 1-1 1H6a1 1 0 0 1-1-1ZM14 3v5h5M9 14h6m-3-3v6",
    Panel: "M3 6q0-2 2-2h14q2 0 2 2v12q0 2-2 2H5q-2 0-2-2ZM10 4v16",
    Options: "M3 6h4m4 0h10M3 12h10m4 0h4M3 18h3m4 0h11M7 6a2 2 0 1 0 4 0 2 2 0 1 0-4 0M13 12a2 2 0 1 0 4 0 2 2 0 1 0-4 0M6 18a2 2 0 1 0 4 0 2 2 0 1 0-4 0",
    Right: "M9 5l7 7-7 7",
    Down: "M5 9l7 7 7-7",
    Close: "M6 6l12 12M18 6 6 18",
    Check: "M4 13l5 5L20 6",
    Alert: "M12 3a9 9 0 1 0 0 18 9 9 0 1 0 0-18ZM12 7v6m0 3v.2",
    Lock: "M5 12q0-2 2-2h10q2 0 2 2v7q0 2-2 2H7q-2 0-2-2ZM8 10V7a4 4 0 0 1 8 0v3M12 14v3",
    Edit: "M4 16 16 4q2-2 4 0t0 4L8 20l-5 1ZM14 6l4 4",
    Save: "M4 3h13l4 4v14H3V3ZM8 3v6h8V3M7 21v-7h10v7",
    Bold: "M7 4h6a4 4 0 0 1 0 8H7ZM7 12h7a4 4 0 0 1 0 8H7ZM8 5h5a3 3 0 0 1 0 6H8ZM8 13h6a3 3 0 0 1 0 6H8Z",
    Italic: "M11 4h8M5 20h8M15 4 9 20",
    Strike: "M18 7c-.8-5-11-5-11 0 0 2 2 3 5 4M6 17c1 5 12 5 12-1M3 12h18",
    Link: "M10 14l4-4M7 11 5 13a4.25 4.25 0 1 0 6 6l2-2m-2-10 2-2a4.25 4.25 0 1 1 6 6l-2 2",
    Undo: "M9 5 3 11l6 6M3 11h11q7 0 7 8",
    Redo: "M15 5l6 6-6 6m6-6H10q-7 0-7 8",
    Wide: "M3 5h18M3 10h18M3 15h18M3 20h12",
    Narrow: "M6 5h12M6 10h12M6 15h12M6 20h8",
}

pub(super) fn icon<'a>(glyph: Icon, size: u32, color: Color) -> Element<'a, Message> {
    svg(glyph.handle())
        .width(size)
        .height(size)
        .style(move |_, _| svg::Style { color: Some(color) })
        .into()
}

pub(super) fn illustration<'a>(width: f32) -> Element<'a, Message> {
    static ART: LazyLock<svg::Handle> =
        LazyLock::new(|| svg::Handle::from_memory(&include_bytes!("vault.svg")[..]));
    svg(ART.clone())
        .width(width)
        .height(width * 174.0 / 240.0)
        .into()
}
