use super::*;
use ratatui::backend::TestBackend;
use ratatui::Terminal;

const LONG: Rows = &[
    ("HEADING", ""),
    ("k", "short"),
    ("a key wider than its column", "goes on a line of its own"),
    (
        "long",
        "one two three four five six seven eight nine ten eleven twelve thirteen \
         fourteen fifteen sixteen seventeen eighteen nineteen twenty twenty-one",
    ),
];

fn text(l: &Line) -> String {
    l.spans.iter().map(|s| s.content.as_ref()).collect()
}

#[test]
fn wrap_keeps_every_word_within_the_width() {
    let s = "alpha beta gamma delta epsilon zeta eta theta iota kappa";
    let w = wrap(s, 12);
    assert!(w.iter().all(|p| p.chars().count() <= 12), "{w:?}");
    assert_eq!(w.join(" "), s);
    // A word longer than the width is cut, not lost.
    let w = wrap("abcdefghijklmnopqrstuvwxyz", 10);
    assert_eq!(w.concat(), "abcdefghijklmnopqrstuvwxyz");
}

#[test]
fn lines_fit_the_box_and_keep_every_description() {
    for w in [40u16, 80, 104] {
        let ls = lines(LONG, w);
        assert!(ls
            .iter()
            .all(|l| text(l).chars().count() <= usize::from(w - 2)));
        let all: String = ls.iter().map(text).collect::<Vec<_>>().join(" ");
        for (k, d) in LONG {
            for word in d.split(' ').chain(k.split(' ')) {
                assert!(all.contains(word), "{word} lost at width {w}");
            }
        }
    }
}

#[test]
fn common_rows_name_colours_writes_and_quit() {
    let keys: Vec<&str> = COMMON.iter().map(|(k, _)| *k).collect();
    for must in [
        "COLOURS",
        "green",
        "amber / yellow",
        "red",
        "dim grey",
        "WRITES TO THE MACHINE",
        "Ctrl-q",
    ] {
        assert!(keys.contains(&must), "{must}");
    }
}

#[test]
fn render_fits_80x24_and_scrolls_to_the_end() {
    let area = Rect::new(0, 0, 80, 24);
    let max = max_scroll(COMMON, area);
    let mut t = Terminal::new(TestBackend::new(80, 24)).unwrap();
    t.draw(|f| render(f, area, "Help — test", COMMON, max))
        .unwrap();
    let buf = t.backend().buffer();
    let rows: Vec<String> = (0..24)
        .map(|y| (0..80).map(|x| buf[(x, y)].symbol().to_string()).collect())
        .collect();
    let all = rows.join("\n");
    assert!(
        all.contains("Ctrl-q"),
        "the last rows are reachable:\n{all}"
    );
    assert!(all.contains('┘'), "the box closes on screen");
}

#[test]
fn scroll_keys_stay_in_range() {
    assert_eq!(scroll_key(KeyCode::Down, 3, 3), Some(3));
    assert_eq!(scroll_key(KeyCode::Up, 0, 3), Some(0));
    assert_eq!(scroll_key(KeyCode::PageDown, 0, 30), Some(10));
    assert_eq!(scroll_key(KeyCode::End, 0, 30), Some(30));
    assert_eq!(scroll_key(KeyCode::Home, 9, 30), Some(0));
    assert_eq!(scroll_key(KeyCode::Char('x'), 1, 30), None);
}
