//! Optional local commissioning evidence from the final terminal frame.
use ratatui::buffer::Buffer;
use std::{
    cell::RefCell,
    fs::{File, OpenOptions},
    io::{self, Write},
    path::Path,
    time::SystemTime,
};

struct FrameEvidence {
    id: String,
    published: u64,
    banner: String,
    verified: bool,
    x: u16,
    y: u16,
    // Exact numeric prefixes and row positions before any modal is painted.
    planes: Vec<(&'static str, u16, String)>,
}

struct Recorder {
    file: File,
    client: String,
    frame: Option<FrameEvidence>,
    previous: Option<(String, u64, u8)>,
}

thread_local! {
    static RECORDER: RefCell<Option<Recorder>> = const { RefCell::new(None) };
}

pub fn configure(path: &Path, client: String) -> io::Result<()> {
    if !matches!(client.as_str(), "web-bpm-hub" | "w5-bpm-hub") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Set BPM_HUB_INJECTION_CLIENT to w5-bpm-hub or web-bpm-hub",
        ));
    }
    let file = OpenOptions::new().create(true).append(true).open(path)?;
    RECORDER.with(|r| {
        *r.borrow_mut() = Some(Recorder {
            file,
            client,
            frame: None,
            previous: None,
        })
    });
    Ok(())
}

pub(crate) fn banner(x: u16, y: u16, text: &str, id: &str, published: u64) {
    RECORDER.with(|r| {
        if let Some(r) = r.borrow_mut().as_mut() {
            r.frame = Some(FrameEvidence {
                id: id.into(),
                published,
                banner: text.into(),
                verified: false,
                x,
                y,
                planes: vec![],
            });
        }
    });
}
pub(crate) fn plane(name: &'static str, y: u16, text: &str) {
    RECORDER.with(|r| {
        if let Some(frame) = r.borrow_mut().as_mut().and_then(|r| r.frame.as_mut()) {
            frame.planes.push((name, y, text.into()));
        }
    });
}

fn visible(buf: &Buffer, x: u16, y: u16, text: &str) -> bool {
    text.chars().enumerate().all(|(i, ch)| {
        let Some(x) = usize::from(x)
            .checked_add(i)
            .and_then(|n| u16::try_from(n).ok())
        else {
            return false;
        };
        buf.cell((x, y))
            .is_some_and(|cell| cell.symbol().chars().eq(std::iter::once(ch)))
    })
}

/// Check the final cells after overlays. Rows clipped at the edge cannot qualify.
pub(crate) fn verify(buf: &Buffer) {
    RECORDER.with(|r| {
        let mut slot = r.borrow_mut();
        let Some(r) = slot.as_mut() else { return };
        if let Some(frame) = &mut r.frame {
            if visible(buf, frame.x, frame.y, &frame.banner) {
                frame.verified = true;
                frame
                    .planes
                    .retain(|(_, y, text)| visible(buf, frame.x, *y, text));
            } else {
                r.frame = None;
            }
        }
    });
}

/// Called once after the terminal backend successfully flushes the frame.
pub fn flushed() -> io::Result<()> {
    RECORDER.with(|r| {
        r.borrow_mut()
            .as_mut()
            .map_or(Ok(()), Recorder::flush_frame)
    })
}

impl Recorder {
    fn flush_frame(&mut self) -> io::Result<()> {
        let Some(frame) = self.frame.take().filter(|f| f.verified) else {
            return Ok(());
        };
        let previous = self
            .previous
            .as_ref()
            .filter(|(id, stamp, _)| id == &frame.id && *stamp == frame.published);
        let mut mask = 0;
        for (plane, _, _) in &frame.planes {
            mask |= if *plane == "H" { 1 } else { 2 };
        }
        if previous.is_some_and(|(_, _, seen)| mask & !seen == 0) {
            return Ok(());
        }
        let combined = mask | previous.map_or(0, |(_, _, seen)| *seen);
        let visible_planes: Vec<_> = frame.planes.iter().map(|(plane, _, _)| *plane).collect();
        let observed = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_millis() as u64;
        let mut bytes = serde_json::to_vec(&serde_json::json!({
            "kind": "rendered",
            "client": self.client,
            "acquisition_id": frame.id,
            "published_at_ms": frame.published,
            "observed_at_ms": observed,
            "visible_planes": visible_planes,
        }))?;
        bytes.push(b'\n');
        self.file.write_all(&bytes)?;
        self.previous = Some((frame.id, frame.published, combined));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{layout::Rect, style::Style};
    use serde_json::Value;

    #[test]
    fn receipts_require_visible_cells_and_flush_then_report_new_planes_once() {
        let path = std::env::temp_dir().join(format!("bpm-hub-frame-{}.jsonl", std::process::id()));
        let _ = std::fs::remove_file(&path);
        configure(&path, "w5-bpm-hub".into()).unwrap();
        let mut buf = Buffer::empty(Rect::new(0, 0, 80, 4));
        let title = "INJECTION LIVE · id one · pub 1200";
        let draw = |buf: &Buffer| {
            banner(0, 0, title, "one", 1200);
            plane("H", 1, "H ΔQ +0.12345");
            plane("V", 2, "V ΔQ -0.12345");
            verify(buf);
        };
        draw(&buf);
        flushed().unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 0);
        buf.set_string(0, 0, title, Style::default());
        buf.set_string(0, 1, "H ΔQ +0.12345", Style::default());
        draw(&buf);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 0);
        flushed().unwrap();
        buf.set_string(0, 2, "V ΔQ -0.12345", Style::default());
        for _ in 0..2 {
            draw(&buf);
            flushed().unwrap();
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let rows: Vec<Value> = text
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["visible_planes"], serde_json::json!(["H"]));
        assert_eq!(rows[1]["visible_planes"], serde_json::json!(["H", "V"]));
        for row in &rows {
            assert_eq!(row["acquisition_id"], "one");
            assert_eq!(row["published_at_ms"], 1200);
            assert_eq!(row["client"], "w5-bpm-hub");
            assert_eq!(row["kind"], "rendered");
            assert!(row["observed_at_ms"].as_u64().unwrap() > 0);
        }
        RECORDER.with(|r| r.borrow_mut().take());
        std::fs::remove_file(path).unwrap();
    }
}
