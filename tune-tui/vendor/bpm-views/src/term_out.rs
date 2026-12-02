//! What the screens send to the terminal itself, and the screenshot the
//! Copy/Export picture is made from.
use ratatui::buffer::Buffer;
use ratatui::style::Color;

/// tui-kit's: bytes for the terminal after the next frame (an OSC 52
/// clipboard write), taken by the binary after the frame.
pub use tui_gfx::{queue_write, take_writes, BACKDROP};

/// The default text color of a screenshot ([`crate::theme::FG`]).
pub const SHOT_FG: Color = Color::Rgb(204, 204, 204);

/// The screen in `buf` with this frame's images, as PNG bytes, on the
/// terminal's background (OSC 11) or [`BACKDROP`]. Empty if the screen has
/// no area.
pub fn shot_png(buf: &Buffer) -> Vec<u8> {
    tui_gfx::shot_png(buf, SHOT_FG)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_text_color_is_the_themes() {
        assert_eq!(SHOT_FG, crate::theme::FG);
    }
}
