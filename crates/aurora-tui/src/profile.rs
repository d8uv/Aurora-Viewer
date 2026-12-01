//! Per-instance isolation: every profile owns its data, cache and log
//! folders and holds an exclusive lock, so a dozen instances on one machine
//! never share a file. There is no D-Bus name, URL handler or single-instance
//! registration (the desktop viewer's `auroraviewer` link routing): nothing
//! here can block another instance from starting.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

pub struct Profile {
    pub name: String,
    pub data: PathBuf,
    pub cache: PathBuf,
    pub config: PathBuf,
    _lock: File,
}

/// A profile name safe as one path component.
pub fn sanitize(name: &str) -> String {
    let s: String = name
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let s = s.trim_matches('_').to_owned();
    if s.is_empty() { "default".into() } else { s }
}

impl Profile {
    /// `explicit` is a `--profile <path>`; otherwise `name` (the profile or
    /// the account) selects `~/.local/share/aurora-tui/<name>` and
    /// `~/.cache/aurora-tui/<name>`. The shared config folder only holds the
    /// user's own macros and defaults, read-only for the viewer.
    pub fn open(name: &str, explicit: Option<&Path>) -> io::Result<Profile> {
        let base = directories::BaseDirs::new().ok_or_else(|| io::Error::other("no home folder"))?;
        let name = sanitize(name);
        let config = base.config_dir().join("aurora-tui");
        let (data, cache) = match explicit {
            Some(dir) => (dir.to_path_buf(), dir.join("cache")),
            None => (
                base.data_local_dir().join("aurora-tui").join(&name),
                base.cache_dir().join("aurora-tui").join(&name),
            ),
        };
        fs::create_dir_all(data.join("logs"))?;
        fs::create_dir_all(&cache)?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(data.join("instance.lock"))?;
        lock_exclusive(&lock).map_err(|_| io::Error::other(format!("profile '{name}' is already running ({})", data.display())))?;
        Ok(Profile {
            name,
            data,
            cache,
            config,
            _lock: lock,
        })
    }

    pub fn log_path(&self) -> PathBuf {
        self.data.join("logs").join("aurora-tui.log")
    }

    /// Logs go to the profile's file only: the terminal belongs to the UI.
    pub fn init_logging(&self) {
        let path = self.log_path();
        // Keep one previous log, like the desktop viewer's rotation.
        let _ = fs::rename(&path, path.with_extension("old.log"));
        let Ok(file) = File::create(&path) else { return };
        let _ = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info,aurora_net=warn"))
            .target(env_logger::Target::Pipe(Box::new(file)))
            .try_init();
    }
}

#[cfg(unix)]
fn lock_exclusive(file: &File) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    // SAFETY: flock on a descriptor this File owns; the lock lives as long as it.
    let r = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if r == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

#[cfg(not(unix))]
fn lock_exclusive(file: &File) -> io::Result<()> {
    file.try_lock().map_err(|e| io::Error::other(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(sanitize("Jane Doe"), "jane_doe");
        assert_eq!(sanitize("../x"), "x");
        assert_eq!(sanitize("  "), "default");
    }

    #[test]
    fn second_instance_is_refused() {
        let dir = std::env::temp_dir().join(format!("aurora-tui-lock-{}", std::process::id()));
        let a = Profile::open("t", Some(&dir)).unwrap();
        assert!(Profile::open("t", Some(&dir)).is_err());
        drop(a);
        assert!(Profile::open("t", Some(&dir)).is_ok());
        let _ = fs::remove_dir_all(dir);
    }
}
