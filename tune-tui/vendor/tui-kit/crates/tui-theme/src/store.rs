// SPDX-License-Identifier: GPL-3.0-or-later
//! The operator's theme, remembered as plot-tui does it
//! (`crates/plot-configs/src/file.rs`, `theme_path` / `theme_load` /
//! `theme_save`): a `.theme.<uid>` file holding the theme's name, mode
//! 0600, written beside and renamed over, never read or written through a
//! link, the uid the one outside the container (`/proc/self/uid_map`).
//!
//! A TUI keeps it in its own directory (`/tmp/<tui>`) and only when that
//! directory is already there: nothing here creates a directory, and a
//! choice that cannot be kept lasts the session. From the hubs' tui-gfx
//! (`theme_store.rs`, ldd-hub-tui 0.25.2).

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

fn nofollow() -> OpenOptions {
    let mut o = OpenOptions::new();
    o.custom_flags(libc::O_NOFOLLOW);
    o
}

/// The uid outside a user namespace (rootless podman runs the TUI as uid 0
/// inside), from `/proc/self/uid_map` text; `euid` when unmapped.
fn outer_uid(euid: u32, uid_map: &str) -> u32 {
    let e = u64::from(euid);
    for line in uid_map.lines() {
        let f: Vec<u64> = line
            .split_whitespace()
            .map_while(|t| t.parse().ok())
            .collect();
        if let [inside, outside, count, ..] = f[..] {
            if e >= inside && e - inside < count {
                return u32::try_from(outside + (e - inside)).unwrap_or(euid);
            }
        }
    }
    euid
}

/// `dir/.theme.<uid>`.
pub fn theme_path(dir: &Path) -> PathBuf {
    let map = fs::read_to_string("/proc/self/uid_map").unwrap_or_default();
    // SAFETY: geteuid has no preconditions and cannot fail.
    let euid = unsafe { libc::geteuid() };
    dir.join(format!(".theme.{}", outer_uid(euid, &map)))
}

/// This operator's saved theme name, if any: at most 32 bytes, letters,
/// digits and spaces only (a label: "Param Page"), never through a link.
pub fn theme_load(dir: &Path) -> Option<String> {
    let f = nofollow().read(true).open(theme_path(dir)).ok()?;
    let mut text = String::new();
    f.take(32).read_to_string(&mut text).ok()?;
    let w = text.trim();
    (!w.is_empty() && w.chars().all(|c| c.is_ascii_alphanumeric() || c == ' '))
        .then(|| w.to_string())
}

/// A new file beside `path`, mode `mode`, never through a link.
fn create_temp(path: &Path, mode: u32) -> io::Result<(File, PathBuf)> {
    let pid = std::process::id();
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    for n in 0..100u32 {
        let tmp = path.with_file_name(format!("{name}.tmp.{pid}.{n}"));
        match nofollow()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&tmp)
        {
            Ok(f) => {
                if let Err(e) = f.set_permissions(fs::Permissions::from_mode(mode)) {
                    let _ = fs::remove_file(&tmp);
                    return Err(e);
                }
                return Ok((f, tmp));
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

/// Remember `name` as this operator's theme in `dir` (which must exist):
/// `.theme.<uid>`, mode 0600, written beside and renamed over. A link in
/// its place is refused, not followed.
pub fn theme_save(dir: &Path, name: &str) -> io::Result<()> {
    let path = theme_path(dir);
    match fs::symlink_metadata(&path) {
        Ok(md) if md.file_type().is_symlink() => {
            return Err(io::Error::from_raw_os_error(libc::ELOOP))
        }
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let (mut f, tmp) = create_temp(&path, 0o600)?;
    let done = f
        .write_all(format!("{name}\n").as_bytes())
        .and_then(|()| f.sync_all())
        .and_then(|()| fs::rename(&tmp, &path));
    if let Err(e) = done {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("tui-theme-store-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir(&d).unwrap();
        d
    }

    #[test]
    fn outer_uid_maps_through_uid_map() {
        let rootless = "         0       1000          1\n         1     100000      65536\n";
        assert_eq!(outer_uid(0, rootless), 1000);
        assert_eq!(outer_uid(5, rootless), 100004);
        assert_eq!(outer_uid(70000, rootless), 70000);
        assert_eq!(outer_uid(7, "garbage\n"), 7);
    }

    #[test]
    fn a_theme_is_kept_per_operator_and_never_through_a_link() {
        let d = scratch("keep");
        assert_eq!(theme_load(&d), None);
        theme_save(&d, "Colorblind").unwrap();
        assert_eq!(theme_load(&d).as_deref(), Some("Colorblind"));
        let p = theme_path(&d);
        assert!(p
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(".theme."));
        assert_eq!(
            fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(fs::read_dir(&d).unwrap().count(), 1, "no temp left");
        fs::remove_file(&p).unwrap();
        std::os::unix::fs::symlink("/etc/hostname", &p).unwrap();
        assert_eq!(theme_load(&d), None, "a link is not read");
        assert!(theme_save(&d, "Soft").is_err(), "nor written through");
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_theme_name_with_a_space_is_read_back() {
        // The hubs save the label ("Param Page", "High contrast") but read
        // back letters and digits only: the pick was lost at the next start.
        let d = scratch("space");
        for t in crate::Theme::ALL {
            theme_save(&d, t.label()).unwrap();
            assert_eq!(theme_load(&d).as_deref(), Some(t.label()));
            assert_eq!(crate::Theme::parse(t.label()), Some(t));
        }
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_missing_directory_is_not_made() {
        let d = scratch("gone").join("not-there");
        assert!(theme_save(&d, "Soft").is_err());
        assert!(!d.exists(), "nothing created");
        assert_eq!(theme_load(&d), None);
        fs::remove_dir_all(d.parent().unwrap()).unwrap();
    }
}
