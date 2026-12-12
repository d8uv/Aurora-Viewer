//! `config.toml` and `macros.toml` under `~/.config/aurora-tui/`. Only the
//! flat `key = value` subset of TOML is read (strings, numbers, booleans,
//! `[section]` headers): enough for these two files without a parser crate.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Str(String),
    Num(f64),
    Bool(bool),
}

pub type Table = BTreeMap<String, Value>;

pub const EXAMPLE: &str = r#"# grid = "agni"  # or "aditi" or a custom login URL
# draw_distance = 64  # metres
# bandwidth_kbps = 500
# enable_rlva = false
# show_sidebar = true
# list_name_format = "legacy"  # "username", "display" or "complete"
# navigation_mode = "chat"  # "vim" adds INSERT/NORMAL modes
# keyword_alerts = "auto"  # "off" or comma-separated keywords
# save_chat_logs = false
# chat_log_location = "/path/to/accounts"  # omit to share desktop Aurora's default
# message_split_delay_ms = 375

# Automatic away status (0 minutes disables it).
# [away]
# idle_minutes = 0
# auto_reply = ""

# Terminal bell: lets Zellij mark a tab that needs attention.
# [bell]
# enabled = true
# instant_messages = true
# dialogs = true
# teleport_offers = true
# local_chat_while_away = true
# keyword_alerts = true"#;

/// Parse the subset; a malformed line is reported with its number and skipped.
pub fn parse(text: &str) -> (Table, Vec<String>) {
    let mut table = Table::new();
    let mut errors = Vec::new();
    let mut section = String::new();
    for (n, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name.trim().to_owned();
            continue;
        }
        let Some((key, rest)) = line.split_once('=') else {
            errors.push(format!("line {}: expected key = value", n + 1));
            continue;
        };
        let key = key.trim().trim_matches('"').to_owned();
        match value(rest.trim()) {
            Some(v) if !key.is_empty() => {
                let full = if section.is_empty() { key } else { format!("{section}.{key}") };
                table.insert(full, v);
            }
            _ => errors.push(format!("line {}: unreadable value", n + 1)),
        }
    }
    (table, errors)
}

fn value(s: &str) -> Option<Value> {
    if let Some(body) = s.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = body.chars();
        while let Some(c) = chars.next() {
            match c {
                '\\' => match chars.next()? {
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    other => out.push(other),
                },
                '"' => {
                    let tail = chars.as_str().trim();
                    return (tail.is_empty() || tail.starts_with('#')).then_some(Value::Str(out));
                }
                c => out.push(c),
            }
        }
        return None;
    }
    if let Some(body) = s.strip_prefix('\'') {
        let end = body.find('\'')?;
        return Some(Value::Str(body[..end].to_owned()));
    }
    let s = s.split('#').next()?.trim();
    match s {
        "true" => Some(Value::Bool(true)),
        "false" => Some(Value::Bool(false)),
        _ => s.parse().ok().map(Value::Num),
    }
}

/// Which events ring the terminal bell (`\x07`), so that Zellij marks the tab.
#[derive(Debug, Clone, PartialEq)]
pub struct Bell {
    pub im: bool,
    pub dialog: bool,
    pub lure: bool,
    pub local_when_afk: bool,
    pub mention: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Keywords {
    #[default]
    Auto,
    Off,
    Custom(Vec<String>),
}

impl Keywords {
    fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "auto" => Self::Auto,
            "off" => Self::Off,
            _ => Self::Custom(
                value
                    .split(',')
                    .map(str::trim)
                    .filter(|word| !word.is_empty())
                    .map(str::to_lowercase)
                    .collect(),
            ),
        }
    }

    pub fn matches(&self, text: &str, names: &[String]) -> bool {
        match self {
            Self::Auto => crate::world::mentions(text, names),
            Self::Off => false,
            Self::Custom(words) => {
                let text = text.to_lowercase();
                words.iter().any(|word| text.contains(word))
            }
        }
    }
}

/// How lists of people (Radar, Friends, Go, left chat rail) write a name.
/// Chat and the status bar always use the complete name (`Display (username)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ListNameFormat {
    /// Legacy account name with "Resident" trimmed ("Fae Charm", "llSay").
    #[default]
    Legacy,
    /// Account login id ("fae.charm", "llsay").
    Username,
    /// Display name alone ("Carter Cole").
    Display,
    /// Display name and username ("Carter Cole (cody.woodhen)").
    Complete,
}

impl ListNameFormat {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "legacy" => Some(Self::Legacy),
            "username" | "user" => Some(Self::Username),
            "display" => Some(Self::Display),
            "complete" | "full" | "both" => Some(Self::Complete),
            _ => None,
        }
    }
}

/// How the keyboard works. `Chat` (the default) has no modes: the composer
/// always takes typing, shortcuts are typed `/commands`, the palette and a few
/// chords no terminal multiplexer binds. `Vim` adds the INSERT/NORMAL layer
/// with single-letter keys, for people who ask for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Keymap {
    #[default]
    Chat,
    Vim,
}

impl Keymap {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "chat" | "default" | "modeless" => Some(Self::Chat),
            "vim" | "modal" => Some(Self::Vim),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub account: Option<String>,
    pub grid: Option<String>,
    pub far: f32,
    pub bandwidth: f32,
    pub rlva: bool,
    pub bell: Bell,
    pub keywords: Keywords,
    pub chat_log: bool,
    pub chat_log_location: Option<String>,
    pub afk_reply: String,
    pub afk_minutes: u64,
    pub split_delay_ms: u64,
    pub show_sidebar: bool,
    pub list_names: ListNameFormat,
    pub keys: Keymap,
    pub macros: BTreeMap<String, String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            account: None,
            grid: None,
            far: 64.0,
            bandwidth: 500.0,
            rlva: false,
            bell: Bell {
                im: true,
                dialog: true,
                lure: true,
                local_when_afk: true,
                mention: true,
            },
            keywords: Keywords::Auto,
            chat_log: false,
            chat_log_location: None,
            afk_reply: String::new(),
            afk_minutes: 0,
            split_delay_ms: 375,
            show_sidebar: true,
            list_names: ListNameFormat::Legacy,
            keys: Keymap::Chat,
            macros: BTreeMap::new(),
        }
    }
}

impl Config {
    pub fn from_tables(config: &Table, macros: &Table) -> Config {
        let mut c = Config::default();
        let s = |k: &str| match config.get(k) {
            Some(Value::Str(s)) if !s.is_empty() => Some(s.clone()),
            _ => None,
        };
        let n = |k: &str| match config.get(k) {
            Some(Value::Num(n)) => Some(*n),
            _ => None,
        };
        let b = |k: &str, d: bool| match config.get(k) {
            Some(Value::Bool(b)) => *b,
            _ => d,
        };
        c.account = s("account");
        c.grid = s("grid").map(crate::cli::grid_uri);
        c.far = n("draw_distance").map_or(c.far, |v| (v as f32).clamp(32.0, 1024.0));
        c.bandwidth = n("bandwidth_kbps").map_or(c.bandwidth, |v| v as f32);
        c.rlva = b("enable_rlva", c.rlva);
        c.keywords = s("keyword_alerts").map_or(Keywords::Auto, |value| Keywords::parse(&value));
        c.chat_log = b("save_chat_logs", false);
        c.chat_log_location = s("chat_log_location");
        c.bell = Bell {
            im: b("bell.instant_messages", c.bell.im),
            dialog: b("bell.dialogs", c.bell.dialog),
            lure: b("bell.teleport_offers", c.bell.lure),
            local_when_afk: b("bell.local_chat_while_away", c.bell.local_when_afk),
            mention: b("bell.keyword_alerts", c.bell.mention),
        };
        if !b("bell.enabled", true) {
            c.bell = Bell {
                im: false,
                dialog: false,
                lure: false,
                local_when_afk: false,
                mention: false,
            };
        }
        c.afk_reply = s("away.auto_reply").unwrap_or_default();
        c.afk_minutes = n("away.idle_minutes").map_or(0, |v| v.max(0.0) as u64);
        c.split_delay_ms = n("message_split_delay_ms").map_or(c.split_delay_ms, |v| v.clamp(100.0, 5000.0) as u64);
        c.show_sidebar = b("show_sidebar", c.show_sidebar);
        if let Some(raw) = s("list_name_format")
            && let Some(fmt) = ListNameFormat::parse(&raw)
        {
            c.list_names = fmt;
        }
        if let Some(raw) = s("navigation_mode")
            && let Some(keys) = Keymap::parse(&raw)
        {
            c.keys = keys;
        }
        for (k, v) in macros {
            if let Value::Str(cmd) = v {
                let name = k.strip_prefix("macros.").unwrap_or(k);
                c.macros.insert(name.to_lowercase(), cmd.clone());
            }
        }
        c
    }

    /// Profile values override global defaults; absent files are optional.
    /// Read/parse errors are surfaced before login, even before logging starts.
    pub fn load(global: &Path, profile: Option<&Path>) -> io::Result<Config> {
        let read = |dir: &Path, name: &str| -> io::Result<Table> {
            let path = dir.join(name);
            let text = match std::fs::read_to_string(&path) {
                Ok(text) => text,
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Table::new()),
                Err(e) => return Err(io::Error::new(e.kind(), format!("{}: {e}", path.display()))),
            };
            let (table, errors) = parse(&text);
            if !errors.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{}: {}", path.display(), errors.join("; ")),
                ));
            }
            Ok(table)
        };
        let mut config = read(global, "config.toml")?;
        let mut macros = read(global, "macros.toml")?;
        if let Some(dir) = profile {
            config.extend(read(dir, "config.toml")?);
            macros.extend(read(dir, "macros.toml")?);
        }
        Ok(Config::from_tables(&config, &macros))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptive_settings_apply_without_legacy_aliases() {
        let descriptive = r#"
draw_distance = 96
bandwidth_kbps = 300
enable_rlva = true
show_sidebar = false
list_name_format = "display"
navigation_mode = "vim"
keyword_alerts = "example"
save_chat_logs = true
chat_log_location = "/example/logs"
message_split_delay_ms = 600
[away]
idle_minutes = 15
auto_reply = "Back soon"
[bell]
instant_messages = false
dialogs = false
teleport_offers = false
local_chat_while_away = false
keyword_alerts = false
"#;
        let (descriptive, errors) = parse(descriptive);
        assert!(errors.is_empty());
        let config = Config::from_tables(&descriptive, &Table::new());
        assert_eq!(config.far, 96.0);
        assert_eq!(config.bandwidth, 300.0);
        assert!(config.rlva && config.chat_log);
        assert!(!config.show_sidebar);
        assert_eq!(config.keys, Keymap::Vim);
        assert_eq!(config.list_names, ListNameFormat::Display);
        assert_eq!(config.afk_minutes, 15);
        assert_eq!(config.afk_reply, "Back soon");
        assert_eq!(config.split_delay_ms, 600);
        assert!(!config.bell.im && !config.bell.dialog && !config.bell.lure && !config.bell.local_when_afk && !config.bell.mention);
        let (old, _) = parse("far = 96\nkeys = \"vim\"\nchat_log = true\n");
        assert_eq!(Config::from_tables(&old, &Table::new()), Config::default());
    }

    #[test]
    fn commented_example_is_complete_and_can_be_enabled() {
        let example: String = EXAMPLE
            .lines()
            .filter_map(|line| line.strip_prefix("# ").filter(|line| line.contains(" = ") || line.starts_with('[')))
            .map(|line| format!("{line}\n"))
            .collect();
        let (table, errors) = parse(&example);
        assert!(errors.is_empty(), "{errors:?}");
        assert!(table.contains_key("chat_log_location"));
        let config = Config::from_tables(&table, &Table::new());
        assert_eq!(config.grid.as_deref(), Some(aurora_net::login::SL_MAIN_GRID));
        assert_eq!(config.chat_log_location.as_deref(), Some("/path/to/accounts"));
    }

    #[test]
    fn subset() {
        let (t, errors) = parse(
            "# c\ndraw_distance = 48\nenable_rlva = true\n[bell]\ninstant_messages = false\n[away]\nauto_reply = \"Away \\\"brb\\\"\" # x\nbad line\n",
        );
        assert_eq!(errors.len(), 1);
        let (m, _) = parse("[macros]\natk = \"/3 attack\"\nDef = '/3 defend'\n");
        let c = Config::from_tables(&t, &m);
        assert_eq!(c.far, 48.0);
        assert!(c.rlva);
        assert!(!c.bell.im && c.bell.dialog);
        assert_eq!(c.afk_reply, "Away \"brb\"");
        assert_eq!(c.macros["atk"], "/3 attack");
        assert_eq!(c.macros["def"], "/3 defend");
    }

    #[test]
    fn keymap_defaults_to_chat_and_vim_is_opt_in() {
        let none = Table::new();
        assert_eq!(Config::from_tables(&none, &none).keys, Keymap::Chat);
        let (t, _) = parse("navigation_mode = \"vim\"\n");
        assert_eq!(Config::from_tables(&t, &none).keys, Keymap::Vim);
        let (t, _) = parse("navigation_mode = \"emacs\"\n");
        assert_eq!(Config::from_tables(&t, &none).keys, Keymap::Chat);
    }

    #[test]
    fn tui_keyword_modes_and_chat_log_configuration() {
        let names = vec!["Carter".to_owned()];
        let empty = Table::new();
        let defaults = Config::from_tables(&empty, &empty);
        assert!(defaults.keywords.matches("Hi Carter!", &names));
        assert!(!defaults.chat_log);
        let (table, _) = parse("keyword_alerts = \"off\"\nsave_chat_logs = true\n");
        let config = Config::from_tables(&table, &empty);
        assert!(!config.keywords.matches("Hi Carter!", &names));
        assert!(config.chat_log);
        let (table, _) = parse("keyword_alerts = \"dragon, RP, , 日本語\"\n");
        let config = Config::from_tables(&table, &empty);
        assert!(config.keywords.matches("DRAGON!", &names));
        assert!(config.keywords.matches("日本語", &names));
        assert!(!config.keywords.matches("Hi Carter!", &names));
        assert!(!config.keywords.matches("nothing", &names));
    }
}
