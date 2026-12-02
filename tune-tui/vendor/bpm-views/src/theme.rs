//! Pinned truecolor palette — the **btop "Default" theme**, mapped onto the
//! BPM-hub UI roles so the TUI suite (bpm-hub / blm-hub / clock-scope) shares
//! one named, reproducible scheme. Each constant is annotated with the btop
//! token it comes from; to swap to another named btop theme, replace the values.

use bpm_registry::status::Health;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::widgets::Block;
use ratatui::Frame;

pub const ACCENT: Color = Color::Rgb(116, 230, 252); // btop cached_mid #74e6fc — headers, keys
pub const OK: Color = Color::Rgb(80, 240, 149); // btop cpu_start #50f095 — live/healthy
pub const WARN: Color = Color::Rgb(242, 226, 102); // btop cpu_mid #f2e266 — attention/paused
pub const ALERT: Color = Color::Rgb(250, 30, 30); // btop cpu_end #fa1e1e — error
pub const FG: Color = Color::Rgb(204, 204, 204); // btop main_fg #cccccc — default text
pub const DIM: Color = Color::Rgb(96, 96, 96); // btop graph_text #606060 — hints/labels
pub const INK: Color = Color::Rgb(0, 0, 0); // btop main_bg #000000 — on bright fills
pub const BG: Color = Color::Rgb(14, 16, 20); // near-black #0e1014 (btop bg = terminal black)
/// Plot canvas: a touch lighter than `BG` so the graph reads as a panel.
pub const PLOT_BG: Color = Color::Rgb(21, 24, 30);
/// Grid rules on the plot canvas — visible against `PLOT_BG` but well below
/// `DIM`, so they never compete with data.
pub const GRID: Color = Color::Rgb(48, 53, 62);

pub const ORBIT_H: Color = Color::Rgb(72, 151, 212); // btop temp_start #4897d4 blue
pub const ORBIT_V: Color = Color::Rgb(255, 64, 182); // btop temp_end #ff40b6 pink
pub const ORBIT_I: Color = Color::Rgb(181, 230, 133); // btop free_mid #b5e685 green
/// Per-plane intensity traces on the trajectory plot. Deliberately NOT the
/// dimmed plane colors they used to be — sharing a hue with the position
/// traces buried them. These are two bright, mutually distinct btop stops
/// that also avoid `ORBIT_I`, so the shared right-hand INT axis stays a
/// neutral scale marker rather than appearing to belong to one trace.
pub const ORBIT_H_INT: Color = Color::Rgb(255, 184, 20); // btop amber #ffb814
pub const ORBIT_V_INT: Color = Color::Rgb(176, 169, 222); // btop lavender #b0a9de

/// 8-trace waveform color cycle (btop gradient stops), wrapping by index.
const WAVE: [Color; 8] = [
    Color::Rgb(80, 240, 149),  // green    #50f095
    Color::Rgb(242, 226, 102), // yellow   #f2e266
    Color::Rgb(250, 30, 30),   // red      #fa1e1e
    Color::Rgb(116, 230, 252), // cyan     #74e6fc
    Color::Rgb(255, 184, 20),  // amber    #ffb814
    Color::Rgb(255, 64, 182),  // pink     #ff40b6
    Color::Rgb(72, 151, 212),  // blue     #4897d4
    Color::Rgb(176, 169, 222), // lavender #b0a9de
];

pub fn wave_color(i: usize) -> Color {
    WAVE[i % WAVE.len()]
}

pub fn health_color(h: Health) -> Color {
    let (r, g, b) = h.color_rgb();
    Color::Rgb(r, g, b)
}

/// Paint the pinned background + foreground across `area` so the app renders
/// identically on every terminal regardless of the user's color scheme. Call
/// first in a screen's render; later widgets draw on top.
pub fn background(frame: &mut Frame, area: Rect) {
    frame.render_widget(Block::default().style(Style::default().bg(BG).fg(FG)), area);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wave_color_wraps() {
        assert_eq!(wave_color(0), wave_color(8));
        assert_eq!(wave_color(3), Color::Rgb(116, 230, 252));
    }

    #[test]
    fn health_ok_is_green() {
        assert_eq!(health_color(Health::Ok), Color::Rgb(80, 240, 149));
    }
}
