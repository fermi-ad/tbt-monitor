//! Copy and export for the Booster page: what a table shows, as tab-separated
//! text for the clipboard (OSC 52, written by the caller through
//! `crate::term_out::queue_write`) or as a file beside the other exports.
//!
//! Files go to `$BPM_HUB_TUI_EXPORT_DIR` (when non-empty) or `/tmp/bpm-hub-tui`.
//! Under W5 that directory is only kept past the container when it is a
//! bind mount; [`lost_on_exit`] says whether it is not.
use base64::Engine;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Where exports go unless `BPM_HUB_TUI_EXPORT_DIR` says otherwise.
pub const DEFAULT_DIR: &str = "/tmp/bpm-hub-tui";
/// How much Copy puts on the clipboard at most (before base64).
pub const COPY_LIMIT: usize = 2_000_000;

/// Column headings and rows of cells, in time order (oldest first).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Table {
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

fn tsv_cell(s: &str) -> String {
    s.replace(['\t', '\n', '\r'], " ")
}

fn csv_cell(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// Tab-separated, at most `max_bytes`: the headers always, then the newest
/// rows that fit.
pub fn to_tsv(t: &Table, max_bytes: usize) -> String {
    let line = |cells: &[String]| {
        let mut l = cells
            .iter()
            .map(|c| tsv_cell(c))
            .collect::<Vec<_>>()
            .join("\t");
        l.push('\n');
        l
    };
    let mut out = line(&t.headers);
    let mut size = out.len();
    let mut keep: Vec<String> = Vec::new();
    for r in t.rows.iter().rev() {
        let l = line(r);
        if size + l.len() > max_bytes {
            break;
        }
        size += l.len();
        keep.push(l);
    }
    out.reserve(size);
    for l in keep.into_iter().rev() {
        out.push_str(&l);
    }
    out
}

pub fn to_csv(t: &Table) -> String {
    let line = |cells: &[String]| {
        let mut l = cells
            .iter()
            .map(|c| csv_cell(c))
            .collect::<Vec<_>>()
            .join(",");
        l.push('\n');
        l
    };
    let mut out = line(&t.headers);
    for r in &t.rows {
        out.push_str(&line(r));
    }
    out
}

/// The terminal sequences that put `text` on the user's clipboard: the
/// CLIPBOARD selection (Ctrl-V in other programs) and then PRIMARY, which
/// xterm pastes with Shift-Insert or Shift+middle-click. Two sequences, not
/// one `;pc;`, so a terminal that reads only the first letter still gets
/// CLIPBOARD. The terminal must allow it (xterm: `SetSelection` out of
/// `disallowedWindowOps`).
pub fn osc52(text: &str) -> String {
    let b = base64::engine::general_purpose::STANDARD.encode(text.as_bytes());
    format!("\x1b]52;c;{b}\x07\x1b]52;p;{b}\x07")
}

/// `$BPM_HUB_TUI_EXPORT_DIR` when set and non-empty, else `/tmp/bpm-hub-tui`.
/// Created (mode 1777, shared like /tmp) when missing.
pub fn export_dir() -> PathBuf {
    let d = std::env::var_os("BPM_HUB_TUI_EXPORT_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_DIR));
    make_dir(&d);
    d
}

fn make_dir(d: &Path) {
    if !d.exists() && fs::create_dir_all(d).is_ok() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(d, fs::Permissions::from_mode(0o1777));
        }
    }
}

/// Writes `bytes` to a new file `name` in [`export_dir`]; a taken name gets
/// `-2`, `-3` ... before its extension. Never overwrites.
pub fn save_bytes(name: &str, bytes: &[u8]) -> io::Result<PathBuf> {
    if name.is_empty() || name.contains(['/', '\\']) || name.contains("..") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "export name must be a plain file name",
        ));
    }
    let dir = export_dir();
    fs::create_dir_all(&dir)?;
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) => (s, format!(".{e}")),
        None => (name, String::new()),
    };
    for k in 1.. {
        let p = if k == 1 {
            dir.join(name)
        } else {
            dir.join(format!("{stem}-{k}{ext}"))
        };
        match OpenOptions::new().write(true).create_new(true).open(&p) {
            Ok(mut f) => {
                f.write_all(bytes)?;
                return Ok(p);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && k < 1000 => continue,
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

fn in_container() -> bool {
    Path::new("/.dockerenv").exists()
        || Path::new("/run/.containerenv").exists()
        || fs::read_to_string("/proc/1/cgroup").is_ok_and(|c| {
            ["docker", "libpod", "kubepods", "containerd"]
                .iter()
                .any(|k| c.contains(k))
        })
}

/// `/proc/self/mountinfo` escapes space, tab, newline and backslash as octal.
fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 3 < b.len() && b[i + 1..i + 4].iter().all(u8::is_ascii_digit) {
            let v = (b[i + 1] - b'0') * 64 + (b[i + 2] - b'0') * 8 + (b[i + 3] - b'0');
            out.push(v);
            i += 4;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Whether `dir` is, per mountinfo text, on a mount of its own: the mount
/// holding it is not the root one, and is not memory (tmpfs) or the
/// container's overlay, which go with the container.
fn on_own_mount(mountinfo: &str, dir: &Path) -> bool {
    let mut best: Option<(usize, bool)> = None;
    for l in mountinfo.lines() {
        let f: Vec<&str> = l.split(' ').collect();
        let Some(dash) = f.iter().position(|x| *x == "-") else {
            continue;
        };
        let (Some(mp), Some(fs)) = (f.get(4), f.get(dash + 1)) else {
            continue;
        };
        let mp = PathBuf::from(unescape(mp));
        if dir.starts_with(&mp) {
            let n = mp.components().count();
            if best.map_or(true, |(m, _)| n >= m) {
                let own = n > 1 && !matches!(*fs, "tmpfs" | "overlay" | "ramfs");
                best = Some((n, own));
            }
        }
    }
    best.is_some_and(|(_, own)| own)
}

/// True when a file written to `dir` is gone once the container exits: this
/// process runs in one and `dir` is not on a mount of its own. False outside
/// a container, and never panics when /proc is missing.
pub fn lost_on_exit(dir: &Path) -> bool {
    if !in_container() {
        return false;
    }
    let abs = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    match fs::read_to_string("/proc/self/mountinfo") {
        Ok(m) => !on_own_mount(&m, &abs),
        Err(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tsv_keeps_newest_under_cap() {
        let t = Table {
            headers: vec!["n".into(), "v".into()],
            rows: (0..100).map(|i| vec![i.to_string(), "x".into()]).collect(),
        };
        let s = to_tsv(&t, 40);
        assert!(s.len() <= 40);
        assert!(s.starts_with("n\tv\n"));
        assert!(s.ends_with("99\tx\n"));
        assert!(!s.contains("\n0\tx\n"));
        assert_eq!(to_tsv(&t, 1 << 20).lines().count(), 101);
    }

    #[test]
    fn osc52_is_base64() {
        assert_eq!(osc52("hi"), "\x1b]52;c;aGk=\x07\x1b]52;p;aGk=\x07");
    }

    #[test]
    fn save_bytes_never_overwrites() {
        let _lock = crate::test_env::lock();
        let d = std::env::temp_dir().join(format!("bht-exp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        struct Restore(Option<std::ffi::OsString>);
        impl Drop for Restore {
            fn drop(&mut self) {
                match self.0.take() {
                    Some(v) => std::env::set_var("BPM_HUB_TUI_EXPORT_DIR", v),
                    None => std::env::remove_var("BPM_HUB_TUI_EXPORT_DIR"),
                }
            }
        }
        let _restore = Restore(std::env::var_os("BPM_HUB_TUI_EXPORT_DIR"));
        std::env::set_var("BPM_HUB_TUI_EXPORT_DIR", &d);
        let a = save_bytes("t.csv", b"1").unwrap();
        let b = save_bytes("t.csv", b"2").unwrap();
        let c = save_bytes("t.csv", b"3").unwrap();
        assert_eq!(a.file_name().unwrap(), "t.csv");
        assert_eq!(b.file_name().unwrap(), "t-2.csv");
        assert_eq!(c.file_name().unwrap(), "t-3.csv");
        assert_eq!(std::fs::read(&a).unwrap(), b"1");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn save_bytes_rejects_paths() {
        for n in ["", "a/b.csv", "..", "a\\b", "x..y"] {
            let e = save_bytes(n, b"x").unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{n}");
        }
    }

    #[test]
    fn mountinfo_decides_own_mount() {
        let m = "1 0 0:1 / / rw - overlay overlay rw\n2 1 0:2 / /tmp rw - tmpfs tmpfs rw\n3 1 8:1 /x /data/out\\040dir rw - ext4 /dev/sda1 rw\n";
        assert!(on_own_mount(m, Path::new("/data/out dir/sub")));
        assert!(!on_own_mount(m, Path::new("/tmp/bpm-hub-tui")));
        assert!(!on_own_mount(m, Path::new("/home")));
        assert!(!lost_on_exit(Path::new("/definitely/missing")) || in_container());
    }
}
