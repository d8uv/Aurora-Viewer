//! Per-instance isolation: each profile owns its data and cache, has a
//! distinct diagnostic log, and holds an exclusive lock. Named profiles
//! share the desktop viewer's log directory, not its log files. Opt-in
//! conversation transcripts use desktop Aurora's per-account paths instead.
//! There is no D-Bus name, URL handler or single-instance registration.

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
    pub preferences: PathBuf,
    pub lock_path: PathBuf,
    log_path: PathBuf,
    _lock: File,
    _coordination_lock: Option<File>,
    _legacy_lock: Option<File>,
}

struct Roots {
    config: PathBuf,
    state: PathBuf,
    cache: PathBuf,
    legacy: PathBuf,
    desktop_logs: PathBuf,
    runtime: Option<PathBuf>,
}

impl Roots {
    fn system() -> io::Result<Self> {
        let base = directories::BaseDirs::new().ok_or_else(|| io::Error::other("no home folder"))?;
        Ok(Self {
            config: base.config_dir().join("aurora-tui"),
            state: base.state_dir().unwrap_or_else(|| base.data_local_dir()).join("aurora-tui"),
            cache: base.cache_dir().join("aurora-tui"),
            legacy: base.data_local_dir().join("aurora-tui"),
            desktop_logs: crate::desktop_paths::logs_dir(),
            runtime: base.runtime_dir().map(Path::to_path_buf),
        })
    }

    fn preferences(&self, name: &str, explicit: Option<&Path>) -> PathBuf {
        explicit.map_or_else(|| self.config.join("profiles").join(sanitize(name)), Path::to_path_buf)
    }

    fn data(&self, name: &str, explicit: Option<&Path>) -> PathBuf {
        explicit.map_or_else(|| self.state.join(sanitize(name)), Path::to_path_buf)
    }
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
        Ok(Roots::system()?.config)
    }

    pub fn data_path(name: &str, explicit: Option<&Path>) -> io::Result<PathBuf> {
        Ok(Roots::system()?.data(name, explicit))
    }

    /// Resolve the account before taking the lock. A bare launch must never
    /// reserve "default" while its user is still choosing an avatar.
    pub fn start(args: &Args, global: &Path, mut prompt: impl FnMut() -> io::Result<String>) -> io::Result<(Profile, Config)> {
        Self::start_with_roots(args, global, &Roots::system()?, &mut prompt)
    }

    fn start_with_roots(
        args: &Args,
        global: &Path,
        roots: &Roots,
        mut prompt: impl FnMut() -> io::Result<String>,
    ) -> io::Result<(Profile, Config)> {
        let selected = if args.profile.is_some() || args.profile_dir.is_some() {
            let name = args.profile.as_deref().unwrap_or("default");
            let preferences = roots.preferences(name, args.profile_dir.as_deref());
            // Only account is needed here. Migrate after locking, not while prompting.
            if args.profile_dir.is_none() {
                match fs::symlink_metadata(preferences.join("config.toml")) {
                    Ok(_) => Some(preferences),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => Some(roots.legacy.join(sanitize(name))),
                    Err(e) => return Err(e),
                }
            } else {
                Some(preferences)
            }
        } else {
            None
        };
        let mut initial = Config::load(global, None)?;
        if let Some(dir) = selected {
            let path = dir.join("config.toml");
            match fs::read_to_string(&path) {
                Ok(text) => {
                    let (table, errors) = crate::config::parse(&text);
                    if !errors.is_empty() {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("{}: {}", path.display(), errors.join(", ")),
                        ));
                    }
                    if table.contains_key("account") {
                        initial.account = Config::from_tables(&table, &Default::default()).account;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        let account = match args.account.as_ref().or(initial.account.as_ref()) {
            Some(name) => Some(username(name)?),
            None if args.offline => None,
            None => Some(username(&prompt()?)?),
        };
        let name = args.profile.as_deref().or(account.as_deref()).unwrap_or("offline");
        let profile = Self::open_with_roots(name, args.profile_dir.as_deref(), roots)?;
        let mut config = Config::load(global, Some(&profile.preferences))?;
        config.account = account;
        profile.create_config(config.account.as_deref())?;
        if args.profile_dir.is_none() {
            create_private_dirs(global)?;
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
            &self.preferences.join("config.toml"),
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

    /// Explicit paths keep their portable layout; named profiles use XDG roots.
    pub fn open(name: &str, explicit: Option<&Path>) -> io::Result<Profile> {
        Self::open_with_roots(name, explicit, &Roots::system()?)
    }

    fn open_with_roots(name: &str, explicit: Option<&Path>, roots: &Roots) -> io::Result<Profile> {
        let name = sanitize(name);
        let config = roots.config.clone();
        let data = roots.data(&name, explicit);
        let preferences = roots.preferences(&name, explicit);
        let cache = explicit.map_or_else(|| roots.cache.join(&name), |dir| dir.join("cache"));
        let log_dir = explicit.map_or_else(|| roots.desktop_logs.clone(), |dir| dir.join("logs"));
        let log_path = log_dir.join(if explicit.is_some() {
            "aurora-tui.log".to_owned()
        } else {
            format!("aurora-tui-{name}.log")
        });
        let (lock_path, lock, coordination_lock, legacy_lock) = if let Some(dir) = explicit {
            create_private_dirs(dir)?;
            let path = dir.join("instance.lock");
            let lock = open_lock(&path)?;
            acquire(&lock, &name, &path)?;
            (path, lock, None, None)
        } else {
            // A stable state lock coordinates sessions with and without XDG_RUNTIME_DIR.
            let state_dir = private_directory(&roots.state, "runtime", true)?;
            let stable_path = roots.state.join("runtime").join(format!("{name}.lock"));
            let stable_lock = open_private_lock(&state_dir, &stable_path, &name)?;
            acquire(&stable_lock, &name, &stable_path)?;
            let runtime = roots.runtime.as_ref().and_then(|root| {
                private_directory(root, "aurora-tui", false).ok().and_then(|dir| {
                    let path = root.join("aurora-tui").join(format!("{name}.lock"));
                    open_private_lock(&dir, &path, &name).ok().map(|lock| (path, lock))
                })
            });
            let (path, lock, coordination) = if let Some((path, lock)) = runtime {
                acquire(&lock, &name, &path)?;
                (path, lock, Some(stable_lock))
            } else {
                (stable_path, stable_lock, None)
            };
            let legacy = roots.legacy.join(&name);
            let old_lock = if legacy.is_dir() {
                let old_path = legacy.join("instance.lock");
                let old_lock = open_lock(&old_path)?;
                acquire(&old_lock, &name, &old_path)?;
                Some(old_lock)
            } else {
                None
            };
            create_private_dirs(&preferences)?;
            for file in ["config.toml", "macros.toml"] {
                migrate_file(&legacy.join(file), &preferences.join(file))?;
            }
            (path, lock, coordination, old_lock)
        };
        create_private_dirs(&log_dir)?;
        create_private_dirs(&cache)?;
        Ok(Profile {
            name,
            data,
            cache,
            config,
            preferences,
            lock_path,
            log_path,
            _lock: lock,
            _coordination_lock: coordination_lock,
            _legacy_lock: legacy_lock,
        })
    }

    pub fn log_path(&self) -> PathBuf {
        self.log_path.clone()
    }

    /// Logs go to the profile's file only: the terminal belongs to the UI.
    pub fn init_logging(&self) {
        let path = self.log_path();
        let Ok(file) = rotate_log(&path) else { return };
        let _ = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info,aurora_net=warn"))
            .target(env_logger::Target::Pipe(Box::new(file)))
            .try_init();
    }
}

fn rotate_log(path: &Path) -> io::Result<File> {
    // The .log.old suffix cannot collide with another named profile's .log.
    match fs::rename(path, path.with_extension("log.old")) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    options.open(path)
}

fn create_private_dirs(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

fn migrate_file(source: &Path, destination: &Path) -> io::Result<()> {
    match fs::symlink_metadata(destination) {
        Ok(_) => return Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut source = match File::open(source) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let mut dest = match OpenOptions::new().write(true).create_new(true).open(destination) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Ok(()),
        Err(e) => return Err(e),
    };
    if let Err(e) = io::copy(&mut source, &mut dest) {
        drop(dest);
        let _ = fs::remove_file(destination);
        return Err(e);
    }
    Ok(())
}

fn open_lock(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).truncate(false).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("profile lock is not a regular file"));
    }
    Ok(file)
}

fn acquire(file: &File, name: &str, path: &Path) -> io::Result<()> {
    lock_exclusive(file).map_err(|e| io::Error::other(format!("cannot lock profile '{name}' ({}): {e}", path.display())))
}

// Walk each component with openat/O_NOFOLLOW, including the fallback's ancestors.
#[cfg(unix)]
fn private_directory(root: &Path, child: &str, create_root: bool) -> io::Result<File> {
    use std::ffi::CString;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Component;

    fn descend(parent: &File, name: &std::ffi::OsStr, create: bool) -> io::Result<File> {
        let name = CString::new(name.as_bytes()).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in path"))?;
        if create {
            // SAFETY: parent is an open directory and name is NUL-terminated.
            if unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), 0o700) } != 0 {
                let e = io::Error::last_os_error();
                if e.kind() != io::ErrorKind::AlreadyExists {
                    return Err(e);
                }
            }
        }
        // SAFETY: parent is an open directory; openat returns an owned descriptor.
        let fd = unsafe {
            libc::openat(
                parent.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: fd was returned by openat and has not been transferred.
        Ok(unsafe { File::from_raw_fd(fd) })
    }

    fn check_directory(dir: &File, private: bool) -> io::Result<()> {
        use std::os::unix::fs::MetadataExt;
        let meta = dir.metadata()?;
        // SAFETY: geteuid has no preconditions.
        let forbidden = if private { 0o077 } else { 0o022 };
        if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & forbidden != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "runtime directory is not private and owned by this user",
            ));
        }
        Ok(())
    }

    if !root.is_absolute() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "runtime root must be absolute"));
    }
    let mut dir = File::open("/")?;
    for component in root.components() {
        match component {
            Component::RootDir => {}
            Component::Normal(name) => dir = descend(&dir, name, create_root)?,
            _ => return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid runtime root")),
        }
    }
    check_directory(&dir, !create_root)?;
    let dir = descend(&dir, child.as_ref(), true)?;
    check_directory(&dir, true)?;
    Ok(dir)
}

#[cfg(unix)]
fn open_private_lock(dir: &File, _path: &Path, name: &str) -> io::Result<File> {
    use std::ffi::CString;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::fs::MetadataExt;
    let filename = CString::new(format!("{name}.lock")).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in lock name"))?;
    // SAFETY: dir is an open directory and filename is NUL-terminated.
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            filename.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
            0o600,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fd was returned by openat and has not been transferred.
    let file = unsafe { File::from_raw_fd(fd) };
    let meta = file.metadata()?;
    // SAFETY: geteuid has no preconditions.
    if !meta.is_file() || meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "profile lock is not private and owned by this user",
        ));
    }
    Ok(file)
}

#[cfg(not(unix))]
fn private_directory(root: &Path, child: &str, _create_root: bool) -> io::Result<PathBuf> {
    let path = root.join(child);
    fs::create_dir_all(&path)?;
    Ok(path)
}

#[cfg(not(unix))]
fn open_private_lock(_dir: &Path, path: &Path, _name: &str) -> io::Result<File> {
    open_lock(path)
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

    fn fixture() -> (PathBuf, Roots) {
        let root = std::env::current_dir()
            .unwrap()
            .join(".scratch")
            .join("profile-tests")
            .join(uuid::Uuid::new_v4().to_string());
        fs::create_dir_all(&root).unwrap();
        let roots = Roots {
            config: root.join("config"),
            state: root.join("state"),
            cache: root.join("cache"),
            legacy: root.join("legacy"),
            desktop_logs: root.join("desktop/logs"),
            runtime: Some(root.join("runtime")),
        };
        fs::create_dir_all(roots.runtime.as_ref().unwrap()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(roots.runtime.as_ref().unwrap(), fs::Permissions::from_mode(0o700)).unwrap();
        }
        (root, roots)
    }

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
        let (root, _) = fixture();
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
        assert_eq!(profile.preferences, data);
        assert_eq!(profile.data, data);
        assert_eq!(profile.cache, data.join("cache"));
        assert_eq!(profile.lock_path, data.join("instance.lock"));
        assert_eq!(profile.log_path(), data.join("logs/aurora-tui.log"));
        assert_eq!(config.account.as_deref(), Some("jane.doe"));
        assert_eq!(config.far, 48.0);
        let stub = fs::read_to_string(data.join("config.toml")).unwrap();
        assert!(stub.contains("# draw_distance = 64"));
        assert!(stub.contains("# navigation_mode = \"chat\""));
        assert!(stub.contains("# chat_log_location = "));
        assert!(!Config::load(&global, Some(&data)).unwrap().chat_log);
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
        let (root, _) = fixture();
        let dir = root.join("profile");
        let a = Profile::open("t", Some(&dir)).unwrap();
        assert!(Profile::open("t", Some(&dir)).is_err());
        drop(a);
        assert!(Profile::open("t", Some(&dir)).is_ok());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn shared_config_stub_never_replaces_existing_settings() {
        let (root, _) = fixture();
        let dir = root.join("global");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        Profile::create_config_file(&path, None, "# Shared defaults").unwrap();
        let stub = fs::read_to_string(&path).unwrap();
        assert!(stub.contains("# save_chat_logs = true"));
        assert!(!Config::load(&dir, None).unwrap().chat_log);
        assert!(!stub.lines().any(|line| line.starts_with("account = ")));
        let enabled = stub.replace("# save_chat_logs = true", "save_chat_logs = true");
        fs::write(&path, &enabled).unwrap();
        Profile::create_config_file(&path, None, "# Shared defaults").unwrap();
        assert!(Config::load(&dir, None).unwrap().chat_log);
        assert_eq!(fs::read_to_string(path).unwrap(), enabled);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn named_profile_migrates_without_overwriting_and_loads_account_before_prompt() {
        let (root, roots) = fixture();
        let legacy = roots.legacy.join("jane");
        let preferences = roots.config.join("profiles/jane");
        fs::create_dir_all(&legacy).unwrap();
        fs::create_dir_all(&preferences).unwrap();
        fs::write(roots.config.join("config.toml"), "draw_distance = 48\n").unwrap();
        fs::write(roots.config.join("macros.toml"), "atk = \"/global\"\n").unwrap();
        fs::write(legacy.join("config.toml"), "account = \"jane\"\ndraw_distance = 32\n").unwrap();
        fs::write(legacy.join("macros.toml"), "atk = \"/legacy\"\n").unwrap();
        fs::write(preferences.join("macros.toml"), "atk = \"/new\"\n").unwrap();
        let args = Args {
            profile: Some("Jane".into()),
            ..Args::default()
        };
        let (profile, config) =
            Profile::start_with_roots(&args, &roots.config, &roots, || panic!("legacy account must be loaded")).unwrap();
        assert_eq!(profile.config, roots.config);
        assert_eq!(profile.preferences, preferences);
        assert_eq!(profile.data, roots.state.join("jane"));
        assert_eq!(profile.cache, roots.cache.join("jane"));
        assert_eq!(profile.log_path(), roots.desktop_logs.join("aurora-tui-jane.log"));
        assert_eq!(profile.lock_path, roots.runtime.as_ref().unwrap().join("aurora-tui/jane.lock"));
        assert_eq!(config.account.as_deref(), Some("jane"));
        assert_eq!(config.far, 32.0);
        assert_eq!(config.macros["atk"], "/new");
        assert_eq!(
            fs::read_to_string(preferences.join("config.toml")).unwrap(),
            fs::read_to_string(legacy.join("config.toml")).unwrap()
        );
        assert_eq!(fs::read_to_string(legacy.join("macros.toml")).unwrap(), "atk = \"/legacy\"\n");
        drop(profile);
        fs::write(preferences.join("config.toml"), "account = \"new\"\ndraw_distance = 96\n").unwrap();
        fs::remove_file(preferences.join("macros.toml")).unwrap();
        let (profile, config) = Profile::start_with_roots(&args, &roots.config, &roots, || panic!("new account must be loaded")).unwrap();
        assert_eq!(config.account.as_deref(), Some("new"));
        assert_eq!(config.far, 96.0);
        assert_eq!(config.macros["atk"], "/legacy");
        drop(profile);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn named_profile_prompts_before_creating_locks_or_migrating() {
        let (root, roots) = fixture();
        let legacy = roots.legacy.join("jane");
        fs::create_dir_all(&legacy).unwrap();
        fs::write(legacy.join("config.toml"), "draw_distance = 32\n").unwrap();
        let args = Args {
            profile: Some("jane".into()),
            ..Args::default()
        };
        assert!(Profile::start_with_roots(&args, &roots.config, &roots, || Err(io::Error::other("cancelled"))).is_err());
        assert!(!roots.state.exists());
        assert!(!roots.config.exists());
        assert!(!legacy.join("instance.lock").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn new_named_profile_directories_are_private_without_changing_existing_modes() {
        use std::os::unix::fs::PermissionsExt;
        let (root, roots) = fixture();
        let profile = Profile::open_with_roots("jane", None, &roots).unwrap();
        for dir in [
            roots.config.clone(),
            roots.config.join("profiles"),
            profile.preferences.clone(),
            roots.state.clone(),
            roots.desktop_logs.clone(),
            roots.cache.clone(),
            profile.cache.clone(),
        ] {
            assert_eq!(fs::metadata(&dir).unwrap().permissions().mode() & 0o077, 0, "{}", dir.display());
        }
        drop(profile);
        fs::set_permissions(&roots.config, fs::Permissions::from_mode(0o755)).unwrap();
        let profile = Profile::open_with_roots("other", None, &roots).unwrap();
        assert_eq!(fs::metadata(&roots.config).unwrap().permissions().mode() & 0o777, 0o755);
        assert_eq!(fs::metadata(&profile.preferences).unwrap().permissions().mode() & 0o077, 0);
        drop(profile);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn named_log_rotation_cannot_overwrite_desktop_or_other_profile_logs() {
        let (root, roots) = fixture();
        let profile = Profile::open_with_roots("jane", None, &roots).unwrap();
        let other = Profile::open_with_roots("jane.old", None, &roots).unwrap();
        let desktop = roots.desktop_logs.join("aurora.log");
        fs::write(&desktop, "desktop").unwrap();
        fs::write(other.log_path(), "other profile").unwrap();
        writeln!(rotate_log(&profile.log_path()).unwrap(), "first").unwrap();
        writeln!(rotate_log(&profile.log_path()).unwrap(), "second").unwrap();
        assert_eq!(fs::read_to_string(&desktop).unwrap(), "desktop");
        assert_eq!(fs::read_to_string(other.log_path()).unwrap(), "other profile");
        assert_eq!(fs::read_to_string(profile.log_path().with_extension("log.old")).unwrap(), "first\n");
        assert_eq!(fs::read_to_string(profile.log_path()).unwrap(), "second\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(profile.log_path()).unwrap().permissions().mode() & 0o077, 0);
        }
        drop(other);
        drop(profile);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn legacy_and_runtime_fallback_locks_coordinate() {
        let (root, mut roots) = fixture();
        let legacy = roots.legacy.join("jane");
        fs::create_dir_all(&legacy).unwrap();
        let old_lock = open_lock(&legacy.join("instance.lock")).unwrap();
        lock_exclusive(&old_lock).unwrap();
        assert!(Profile::open_with_roots("jane", None, &roots).is_err());
        drop(old_lock);
        let profile = Profile::open_with_roots("jane", None, &roots).unwrap();
        let old_lock = open_lock(&legacy.join("instance.lock")).unwrap();
        assert!(lock_exclusive(&old_lock).is_err());
        roots.runtime = None;
        assert!(Profile::open_with_roots("jane", None, &roots).is_err());
        drop(profile);
        let fallback = Profile::open_with_roots("jane", None, &roots).unwrap();
        assert_eq!(fallback.lock_path, roots.state.join("runtime/jane.lock"));
        assert!(lock_exclusive(&old_lock).is_err());
        drop(fallback);
        assert!(lock_exclusive(&old_lock).is_ok());
        drop(old_lock);
        assert!(legacy.join("instance.lock").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn unsafe_runtime_directory_falls_back_without_following_symlinks() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let (root, roots) = fixture();
        let runtime = roots.runtime.as_ref().unwrap();
        fs::set_permissions(runtime, fs::Permissions::from_mode(0o755)).unwrap();
        let profile = Profile::open_with_roots("jane", None, &roots).unwrap();
        assert_eq!(profile.lock_path, roots.state.join("runtime/jane.lock"));
        drop(profile);
        fs::set_permissions(runtime, fs::Permissions::from_mode(0o700)).unwrap();
        symlink(root.join("elsewhere"), runtime.join("aurora-tui")).unwrap();
        let profile = Profile::open_with_roots("jane", None, &roots).unwrap();
        assert_eq!(profile.lock_path, roots.state.join("runtime/jane.lock"));
        assert!(!root.join("elsewhere").exists());
        drop(profile);
        fs::remove_file(runtime.join("aurora-tui")).unwrap();
        fs::create_dir(runtime.join("aurora-tui")).unwrap();
        fs::set_permissions(runtime.join("aurora-tui"), fs::Permissions::from_mode(0o700)).unwrap();
        symlink(root.join("elsewhere"), runtime.join("aurora-tui/jane.lock")).unwrap();
        let profile = Profile::open_with_roots("jane", None, &roots).unwrap();
        assert_eq!(profile.lock_path, roots.state.join("runtime/jane.lock"));
        assert!(!root.join("elsewhere").exists());
        drop(profile);
        fs::remove_dir_all(root).unwrap();
    }
}
