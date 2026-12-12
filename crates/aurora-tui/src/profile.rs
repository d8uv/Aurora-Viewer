//! Per-instance isolation: every profile owns its data, cache and log
//! folders and holds an exclusive lock, so a dozen instances on one machine
//! never share mutable profile data. Opt-in conversation transcripts use
//! desktop Aurora's per-account paths instead. There is no D-Bus name, URL handler or single-instance
//! registration (the desktop viewer's `auroraviewer` link routing): nothing
//! here can block another instance from starting.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::{cli::Args, config::Config};
use aurora_i18n::tr;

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
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let s = s.trim_matches(['_', '.']).to_owned();
    if s.is_empty() { "default".into() } else { s }
}

impl Profile {
    pub fn config_root() -> io::Result<PathBuf> {
        let base = directories::BaseDirs::new().ok_or_else(|| io::Error::other("no home folder"))?;
        Ok(base.config_dir().join("aurora-tui"))
    }

    pub fn data_path(name: &str, explicit: Option<&Path>) -> io::Result<PathBuf> {
        match explicit {
            Some(dir) => Ok(dir.to_path_buf()),
            None => {
                let base = directories::BaseDirs::new().ok_or_else(|| io::Error::other("no home folder"))?;
                Ok(base.data_local_dir().join("aurora-tui").join(sanitize(name)))
            }
        }
    }

    /// Resolve the account before taking the lock. A bare launch must never
    /// reserve "default" while its user is still choosing an avatar.
    pub fn start(args: &Args, global: &Path, mut prompt: impl FnMut() -> io::Result<String>) -> io::Result<(Profile, Config)> {
        let selected = if args.profile.is_some() || args.profile_dir.is_some() {
            Some(Self::data_path(
                args.profile.as_deref().unwrap_or("default"),
                args.profile_dir.as_deref(),
            )?)
        } else {
            None
        };
        let initial = Config::load(global, selected.as_deref())?;
        let account = match args.account.as_ref().or(initial.account.as_ref()) {
            Some(name) => Some(username(name)?),
            None if args.offline => None,
            None => Some(username(&prompt()?)?),
        };
        let name = args.profile.as_deref().or(account.as_deref()).unwrap_or("offline");
        let profile = Self::open(name, args.profile_dir.as_deref())?;
        let mut config = Config::load(global, Some(&profile.data))?;
        config.account = account;
        profile.create_config(config.account.as_deref())?;
        if args.profile_dir.is_none() {
            fs::create_dir_all(global)?;
            Self::create_config_file(
                &global.join("config.toml"),
                None,
                "# Shared defaults for every Aurora Chat profile.\n# Profile settings and command-line options override these values.",
            )?;
        }
        Ok((profile, config))
    }

    fn create_config(&self, account: Option<&str>) -> io::Result<()> {
        Self::create_config_file(
            &self.data.join("config.toml"),
            account,
            "# Profile settings override the global config.toml (see /paths).\n# Command-line options override both. No passwords or MFA codes here.",
        )
    }

    fn create_config_file(path: &Path, account: Option<&str>, header: &str) -> io::Result<()> {
        let mut file = match OpenOptions::new().write(true).create_new(true).open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Ok(()),
            Err(e) => return Err(e),
        };
        writeln!(file, "{header}")?;
        if let Some(account) = account {
            writeln!(file, "account = \"{account}\"")?;
        }
        writeln!(file, "{}", crate::config::EXAMPLE)
    }

    /// `explicit` is a `--profile <path>`; otherwise `name` (the profile or
    /// the account) selects `~/.local/share/aurora-tui/<name>` and
    /// `~/.cache/aurora-tui/<name>`. The shared config folder only holds the
    /// user's own macros and defaults; existing files are never overwritten.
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
        lock_exclusive(&lock).map_err(|e| io::Error::other(format!("cannot lock profile '{name}' ({}): {e}", data.display())))?;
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

/// Accept an account username or legacy name, never a display name. Reuse
/// aurora-net's LLCacheName::buildUsername normalization after validation.
pub fn username(name: &str) -> io::Result<String> {
    let parts: Vec<_> = name.trim().split(['.', ' ', '\t']).filter(|s| !s.is_empty()).collect();
    if parts.is_empty()
        || parts.len() > 2
        || parts.iter().any(|s| !s.bytes().all(|c| c.is_ascii_alphanumeric()))
        || name.trim().starts_with('.')
        || name.trim().ends_with('.')
        || name.contains("..")
    {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, tr!("tui-invalid-account")));
    }
    Ok(aurora_net::estate::username_of(&parts.join(" ")))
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
        assert_eq!(sanitize("jane.doe"), "jane.doe");
        assert_eq!(sanitize("../x"), "x");
        assert_eq!(sanitize("  "), "default");
    }

    #[test]
    fn tui_username_profiles() {
        for spelling in ["Jane Doe", "jane.doe", " Jane   Doe "] {
            assert_eq!(username(spelling).unwrap(), "jane.doe");
        }
        for spelling in ["Jane", "Jane Resident", "jane.resident"] {
            assert_eq!(username(spelling).unwrap(), "jane");
        }
        for invalid in ["", "../jane", "Jane Doe Extra", "Jane\nDoe", "jane..doe", ".jane"] {
            assert!(username(invalid).is_err(), "{invalid}");
        }
        assert_eq!(
            Profile::data_path(&username("Jane Doe").unwrap(), None).unwrap(),
            Profile::data_path(&username("jane.doe").unwrap(), None).unwrap()
        );
    }

    #[test]
    fn tui_profile_prompt_config_and_lock() {
        let root = std::env::temp_dir().join(format!("aurora-tui-start-{}", std::process::id()));
        let global = root.join("global");
        let data = root.join("profile");
        fs::create_dir_all(&global).unwrap();
        fs::write(global.join("config.toml"), "draw_distance = 48\nbandwidth_kbps = 300\n").unwrap();
        fs::write(global.join("macros.toml"), "atk = \"/3 attack\"\n").unwrap();
        let args = Args {
            profile_dir: Some(data.clone()),
            ..Args::default()
        };
        assert!(Profile::start(&args, &global, || Err(io::Error::other("cancelled"))).is_err());
        assert!(!data.exists(), "prompting must happen before creating or locking a profile");
        let (profile, config) = Profile::start(&args, &global, || Ok("Jane Doe".into())).unwrap();
        assert_eq!(profile.name, "jane.doe");
        assert_eq!(config.account.as_deref(), Some("jane.doe"));
        assert_eq!(config.far, 48.0);
        let stub = fs::read_to_string(data.join("config.toml")).unwrap();
        assert!(stub.contains("# draw_distance = 64"));
        assert!(stub.contains("# navigation_mode = \"chat\""));
        assert!(stub.contains("# chat_log_location = "));
        assert!(Profile::start(&args, &global, || panic!("account is already configured")).is_err());
        drop(profile);
        fs::write(data.join("config.toml"), "account = \"jane.doe\"\ndraw_distance = 32\n").unwrap();
        fs::write(data.join("macros.toml"), "atk = \"/3 defend\"\n").unwrap();
        let (profile, config) = Profile::start(&args, &global, || panic!("do not prompt")).unwrap();
        assert_eq!(config.far, 32.0);
        assert_eq!(config.bandwidth, 300.0);
        assert_eq!(config.macros["atk"], "/3 defend");
        assert_eq!(
            fs::read_to_string(data.join("config.toml")).unwrap(),
            "account = \"jane.doe\"\ndraw_distance = 32\n"
        );
        drop(profile);
        fs::write(global.join("config.toml"), "draw_distance = 48\nnavigation_mode = \"vim\"\n").unwrap();
        fs::write(
            data.join("config.toml"),
            "account = \"jane.doe\"\ndraw_distance = 96\nnavigation_mode = \"chat\"\n",
        )
        .unwrap();
        let (profile, config) = Profile::start(&args, &global, || panic!("do not prompt")).unwrap();
        assert_eq!(config.far, 96.0);
        assert_eq!(config.keys, crate::config::Keymap::Chat);
        drop(profile);
        fs::write(data.join("config.toml"), "bad line").unwrap();
        assert!(Profile::start(&args, &global, || panic!("bad config must stop startup")).is_err());
        fs::remove_dir_all(root).unwrap();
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

    #[test]
    fn shared_config_stub_never_replaces_existing_settings() {
        let dir = std::env::temp_dir().join(format!("aurora-tui-global-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        Profile::create_config_file(&path, None, "# Shared defaults").unwrap();
        let stub = fs::read_to_string(&path).unwrap();
        assert!(stub.contains("# save_chat_logs = false"));
        assert!(!stub.lines().any(|line| line.starts_with("account = ")));
        fs::write(&path, "save_chat_logs = true\n").unwrap();
        Profile::create_config_file(&path, None, "# Shared defaults").unwrap();
        assert!(Config::load(&dir, None).unwrap().chat_log);
        assert_eq!(fs::read_to_string(path).unwrap(), "save_chat_logs = true\n");
        fs::remove_dir_all(dir).unwrap();
    }
}
