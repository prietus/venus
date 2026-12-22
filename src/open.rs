//! Shows a file or an address with the program which the desktop has
//! for it: the booklet of an album, a cover in its full size.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

/// The command which does that on this system.
const OPENER: &str = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };

/// How long a cover which was written for a viewer is kept.
const KEPT: Duration = Duration::from_secs(24 * 60 * 60);

/// `target`: a path, or an address which begins with `https://`.
pub fn show(target: &str) -> Result<(), String> {
    let mut child = Command::new(OPENER)
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("{OPENER}: {e}"))?;
    // it ends when it has told the viewer, or when the viewer ends
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// A name for a file: without what a path can not contain.
fn file_name(name: &str) -> String {
    let clean: String = name.chars().map(|c| if c.is_control() || matches!(c, '/' | '\\' | ':') { '_' } else { c }).take(120).collect();
    match clean.trim().trim_matches('.') {
        "" => "cover".to_owned(),
        clean => clean.to_owned(),
    }
}

/// `~/.cache/venus/covers`, or where XDG_CACHE_HOME says.
fn directory() -> Result<PathBuf, String> {
    let cache = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
        .ok_or("There is no place for the file")?;
    let directory = cache.join("venus").join("covers");
    std::fs::create_dir_all(&directory).map_err(|e| format!("{}: {e}", directory.display()))?;
    Ok(directory)
}

/// Writes a picture as MPD has sent it (i.e. in its full size) into
/// a file for a viewer, and returns the path.  The files of other
/// days are removed.
pub fn keep(name: &str, data: &[u8]) -> Result<String, String> {
    let directory = directory()?;
    for file in std::fs::read_dir(&directory).into_iter().flatten().flatten() {
        let age = file.metadata().and_then(|m| m.modified()).ok().and_then(|at| SystemTime::now().duration_since(at).ok());
        if age.is_some_and(|age| age > KEPT) {
            let _ = std::fs::remove_file(file.path());
        }
    }

    let extension = image::guess_format(data).ok().and_then(|f| f.extensions_str().first().copied()).unwrap_or("jpg");
    let path = directory.join(format!("{}.{extension}", file_name(name)));
    std::fs::write(&path, data).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_files() {
        assert_eq!(file_name("Miles Davis – Kind Of Blue"), "Miles Davis – Kind Of Blue");
        assert_eq!(file_name("AC/DC: Back\\in\tBlack"), "AC_DC_ Back_in_Black");
        assert_eq!(file_name(" .. "), "cover");
        assert_eq!(file_name(""), "cover");
        assert_eq!(file_name(&"ñ".repeat(500)).chars().count(), 120);
    }
}
