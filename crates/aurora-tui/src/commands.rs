//! The command registry: every typed `/command` in one table.
//!
//! The same table feeds the dispatcher (`App::run_command`), the live menu
//! under the composer when a line starts with `/`, the palette, `/help` and
//! the "did you mean" of a mistyped command. A key, a button or a menu row
//! never carries its own copy of a command: it calls the function the typed
//! command calls. Chat syntax (`/w`, `/s`, `/me`, `/N`, `//`) is not here: it
//! shapes what is said and is the same in every Second Life viewer.

use aurora_i18n::tr;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmd {
    Help,
    Im,
    Pay,
    Tp,
    Home,
    Sit,
    Stand,
    GroundSit,
    Walk,
    Stop,
    TpOffer,
    TpRequest,
    Who,
    Group,
    Outfit,
    Ao,
    Afk,
    Balance,
    Radar,
    Friends,
    Go,
    Dialogs,
    Find,
    Sidebar,
    Paths,
    Palette,
    Say,
    Close,
    Quit,
}

/// What the palette does with a command that needs more than its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Needs {
    /// Runs at once.
    Nothing,
    /// Puts `/name ` in the composer, so the rest is typed.
    Input,
}

pub struct Spec {
    pub cmd: Cmd,
    pub name: &'static str,
    /// Other names that run the same command (Firestorm's `tph`…).
    pub aliases: &'static [&'static str],
    pub needs: Needs,
    usage: fn() -> &'static str,
    help: fn() -> &'static str,
}

impl Spec {
    /// The arguments, `<required>` and `[optional]`; empty without any.
    pub fn usage(&self) -> &'static str {
        (self.usage)()
    }

    pub fn help(&self) -> &'static str {
        (self.help)()
    }

    /// `/pay [name] [amount]`
    pub fn typed(&self) -> String {
        match self.usage() {
            "" => format!("/{}", self.name),
            usage => format!("/{} {usage}", self.name),
        }
    }

    fn answers_to(&self, word: &str) -> bool {
        self.name.eq_ignore_ascii_case(word) || self.aliases.iter().any(|a| a.eq_ignore_ascii_case(word))
    }
}

macro_rules! spec {
    ($cmd:ident, $name:literal, [$($alias:literal),*], $needs:ident, $help:literal, $usage:literal) => {
        Spec {
            cmd: Cmd::$cmd,
            name: $name,
            aliases: &[$($alias),*],
            needs: Needs::$needs,
            usage: || tr!($usage),
            help: || tr!($help),
        }
    };
    ($cmd:ident, $name:literal, [$($alias:literal),*], $needs:ident, $help:literal) => {
        Spec {
            cmd: Cmd::$cmd,
            name: $name,
            aliases: &[$($alias),*],
            needs: Needs::$needs,
            usage: || "",
            help: || tr!($help),
        }
    };
}

/// In the order the menu lists them.
pub const SPECS: &[Spec] = &[
    spec!(Help, "help", [], Nothing, "tui-cmd-help", "tui-cmd-help-args"),
    spec!(Im, "im", [], Input, "tui-cmd-im", "tui-cmd-im-args"),
    spec!(Pay, "pay", [], Input, "tui-cmd-pay", "tui-cmd-pay-args"),
    spec!(Tp, "tp", ["teleport"], Input, "tui-cmd-tp", "tui-cmd-tp-args"),
    spec!(Home, "home", ["tph"], Nothing, "tui-cmd-home"),
    spec!(Sit, "sit", [], Nothing, "tui-cmd-sit", "tui-cmd-sit-args"),
    spec!(Stand, "stand", [], Nothing, "tui-cmd-stand"),
    spec!(GroundSit, "groundsit", [], Nothing, "tui-cmd-groundsit"),
    spec!(Walk, "walk", [], Input, "tui-cmd-walk", "tui-cmd-walk-args"),
    spec!(Stop, "stop", [], Nothing, "tui-cmd-stop"),
    spec!(
        TpOffer,
        "tpoffer",
        [],
        Input,
        "tui-cmd-teleport-offer",
        "tui-cmd-teleport-offer-args"
    ),
    spec!(
        TpRequest,
        "tprequest",
        ["tpreq"],
        Input,
        "tui-cmd-teleport-request",
        "tui-cmd-teleport-request-args"
    ),
    spec!(Who, "who", ["inspect"], Input, "tui-cmd-who", "tui-cmd-who-args"),
    spec!(Group, "group", [], Input, "tui-cmd-group", "tui-cmd-group-args"),
    spec!(Outfit, "outfit", [], Nothing, "tui-cmd-outfit", "tui-cmd-outfit-args"),
    spec!(Ao, "ao", [], Input, "tui-cmd-ao", "tui-cmd-ao-args"),
    spec!(Afk, "afk", [], Nothing, "tui-cmd-afk"),
    spec!(Balance, "balance", [], Nothing, "tui-cmd-balance"),
    spec!(Radar, "radar", [], Nothing, "tui-cmd-radar"),
    spec!(Friends, "friends", [], Nothing, "tui-cmd-friends"),
    spec!(Go, "go", [], Nothing, "tui-cmd-go"),
    spec!(Dialogs, "dialogs", [], Nothing, "tui-cmd-dialogs"),
    spec!(Find, "find", [], Input, "tui-cmd-find", "tui-cmd-find-args"),
    spec!(Sidebar, "sidebar", [], Nothing, "tui-cmd-sidebar", "tui-cmd-sidebar-args"),
    spec!(Paths, "paths", [], Nothing, "tui-cmd-paths"),
    spec!(Palette, "palette", [], Nothing, "tui-cmd-palette"),
    spec!(Say, "say", [], Input, "tui-cmd-say", "tui-cmd-say-args"),
    spec!(Close, "close", [], Nothing, "tui-cmd-close"),
    spec!(Quit, "quit", ["logout"], Nothing, "tui-cmd-quit"),
];

pub fn find(word: &str) -> Option<&'static Spec> {
    SPECS.iter().find(|s| s.answers_to(word))
}

pub fn spec(cmd: Cmd) -> &'static Spec {
    SPECS.iter().find(|s| s.cmd == cmd).expect("every command has a spec")
}

/// A row of the menu under the composer: a command or a macro.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub name: String,
    pub usage: String,
    pub help: String,
}

/// Commands, then macros, whose name (or alias) starts with `prefix`; the
/// ones named by the prefix before those only an alias answers to.
pub fn suggestions(prefix: &str, macros: &BTreeMap<String, String>) -> Vec<Suggestion> {
    let prefix = prefix.to_ascii_lowercase();
    let mut specs: Vec<&Spec> = SPECS
        .iter()
        .filter(|s| s.name.starts_with(&prefix) || s.aliases.iter().any(|a| a.starts_with(&prefix)))
        // A macro of the same name is what runs, so it is what the menu shows.
        .filter(|s| !macros.contains_key(s.name))
        .collect();
    specs.sort_by_key(|s| !s.name.starts_with(&prefix));
    let mut out: Vec<Suggestion> = specs
        .into_iter()
        .map(|s| Suggestion {
            name: s.name.to_owned(),
            usage: s.usage().to_owned(),
            help: s.help().to_owned(),
        })
        .collect();
    out.extend(
        macros
            .iter()
            .filter(|(name, _)| name.starts_with(&prefix))
            .map(|(name, expansion)| Suggestion {
                name: name.clone(),
                usage: String::new(),
                help: expansion.clone(),
            }),
    );
    out
}

/// The command a mistyped word was probably meant to be.
pub fn did_you_mean(word: &str) -> Option<&'static str> {
    let word = word.to_ascii_lowercase();
    if let Some(s) = SPECS.iter().find(|s| s.name.starts_with(&word)) {
        return Some(s.name);
    }
    let limit = if word.len() <= 4 { 1 } else { 2 };
    SPECS
        .iter()
        .filter_map(|s| {
            std::iter::once(s.name)
                .chain(s.aliases.iter().copied())
                .map(|n| distance(&word, n))
                .min()
                .filter(|d| *d <= limit)
                .map(|d| (d, s.name))
        })
        .min_by_key(|(d, _)| *d)
        .map(|(_, name)| name)
}

/// Levenshtein distance of two short ASCII words.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = (diagonal + usize::from(ca != *cb)).min(row[j] + 1).min(above + 1);
            diagonal = above;
        }
    }
    row[b.len()]
}

/// The text of `/help`: the keys, then every command from the table.
pub fn help_text(vim: bool) -> String {
    let mut out = String::from(tr!("tui-help-keys"));
    if vim {
        out.push('\n');
        out.push_str(tr!("tui-help-keys-vim"));
    }
    out.push_str("\n\n");
    out.push_str(tr!("tui-help-commands"));
    for s in SPECS {
        out.push_str(&format!("\n  {} — {}", s.typed(), s.help()));
    }
    out
}

/// One command, for `/help pay`.
pub fn describe(spec: &Spec) -> String {
    let mut out = format!("{} — {}", spec.typed(), spec.help());
    if !spec.aliases.is_empty() {
        let aliases: Vec<String> = spec.aliases.iter().map(|a| format!("/{a}")).collect();
        out.push_str(&format!(" ({})", aliases.join(", ")));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tui_registry_names_are_unique_and_every_spec_is_described() {
        let mut seen = std::collections::HashSet::new();
        for s in SPECS {
            for name in std::iter::once(&s.name).chain(s.aliases) {
                assert!(seen.insert(*name), "/{name} is listed twice");
                assert!(name.chars().all(|c| c.is_ascii_lowercase()), "/{name}");
            }
            assert!(!s.help().is_empty(), "/{} has no help", s.name);
            assert_eq!(spec(s.cmd).name, s.name);
            assert_eq!(find(&s.name.to_uppercase()).map(|f| f.cmd), Some(s.cmd));
        }
        assert_eq!(SPECS.len(), 29);
        // Chat syntax is not a command: it must stay the viewers' own.
        for word in ["w", "s", "me"] {
            assert!(find(word).is_none());
        }
    }

    #[test]
    fn tui_firestorm_names_run_the_same_command() {
        assert_eq!(find("tph").map(|s| s.cmd), Some(Cmd::Home));
        assert_eq!(find("TelePort").map(|s| s.cmd), Some(Cmd::Tp));
        assert_eq!(find("tpreq").map(|s| s.cmd), Some(Cmd::TpRequest));
    }

    #[test]
    fn tui_menu_lists_prefix_matches_then_macros() {
        let macros = BTreeMap::from([("pal".to_owned(), "/3 attack".to_owned()), ("zap".to_owned(), "/stand".to_owned())]);
        let names = |p: &str| suggestions(p, &macros).into_iter().map(|s| s.name).collect::<Vec<_>>();
        assert_eq!(names("pa"), ["pay", "paths", "palette", "pal"]);
        assert_eq!(
            names("tp"),
            ["tp", "tpoffer", "tprequest", "home"],
            "names first, then the alias hits"
        );
        assert_eq!(names("tel"), ["tp"], "an alias keeps the command's name");
        assert_eq!(names("zap"), ["zap"]);
        assert_eq!(names("").len(), SPECS.len() + 2);
        assert!(names("qqq").is_empty());
        let shadowing = BTreeMap::from([("pay".to_owned(), "/pay Bob 10".to_owned())]);
        let shadowed = suggestions("pay", &shadowing);
        assert_eq!(shadowed.len(), 1, "a macro replaces the command it is named after");
        assert_eq!(shadowed[0].help, "/pay Bob 10");
        assert_eq!(suggestions("pay", &macros)[0].help, spec(Cmd::Pay).help());
    }

    #[test]
    fn tui_mistyped_commands_get_a_suggestion() {
        assert_eq!(did_you_mean("hom"), Some("home"));
        assert_eq!(did_you_mean("tprequst"), Some("tprequest"));
        assert_eq!(did_you_mean("sitt"), Some("sit"));
        assert_eq!(did_you_mean("shrug"), None);
        assert_eq!(did_you_mean("zzz"), None);
    }

    #[test]
    fn tui_help_text_lists_every_command() {
        let text = help_text(false);
        for s in SPECS {
            assert!(text.contains(&s.typed()), "{}", s.name);
        }
        assert!(!text.contains("tui-"), "a help line is missing its translation");
        assert!(!text.contains(tr!("tui-help-keys-vim")));
        assert!(help_text(true).contains(tr!("tui-help-keys-vim")));
        assert!(describe(spec(Cmd::Home)).contains("/tph"));
    }
}
