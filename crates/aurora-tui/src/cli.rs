//! Command line. Hand-parsed: the flag set is small and stays dependency-free.

use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq)]
pub enum Location {
    Last,
    Home,
    Slurl(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Args {
    pub account: Option<String>,
    pub profile: Option<String>,
    pub profile_dir: Option<PathBuf>,
    pub location: Location,
    pub grid: Option<String>,
    pub language: Option<String>,
    pub far: Option<f32>,
    pub bandwidth: Option<f32>,
    pub rlva: bool,
    pub offline: bool,
}

#[derive(Debug, PartialEq)]
pub enum Parsed {
    Run(Box<Args>),
    Version,
    Help(Option<String>),
    Notices,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            account: None,
            profile: None,
            profile_dir: None,
            location: Location::Last,
            grid: None,
            language: None,
            far: None,
            bandwidth: None,
            rlva: false,
            offline: false,
        }
    }
}

/// `--flag value` and `--flag=value` forms. An unknown flag is an error,
/// never silently ignored, so that a typo cannot log in somewhere unexpected.
pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Parsed, String> {
    let args: Vec<String> = args.into_iter().collect();
    let language = language_override(&args);
    let mut out = Args::default();
    let mut it = args.into_iter().peekable();
    while let Some(arg) = it.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f.to_owned(), Some(v.to_owned())),
            _ => (arg.clone(), None),
        };
        match flag.as_str() {
            "--version" | "-V" => return Ok(Parsed::Version),
            "--help" | "-h" => return Ok(Parsed::Help(language)),
            "--notices" => return Ok(Parsed::Notices),
            "--account" | "-a" => {
                if out.account.is_some() {
                    return Err("account specified more than once".into());
                }
                out.account = Some(value(&mut it, &inline, "--account")?);
            }
            "--login" => {
                if out.account.is_some() {
                    return Err("account specified more than once".into());
                }
                let first = value(&mut it, &inline, "--login")?;
                let last = it
                    .next_if(|v| !v.starts_with('-') && !v.is_empty())
                    .ok_or_else(|| "--login needs FIRST and LAST; the password is prompted securely".to_owned())?;
                out.account = Some(format!("{first} {last}"));
            }
            "--profile" | "-p" => {
                let v = value(&mut it, &inline, "--profile")?;
                // A path names the folder itself; a bare word names a profile
                // under the standard data folders.
                if v.contains('/') || v.contains('\\') {
                    out.profile_dir = Some(PathBuf::from(v));
                } else {
                    out.profile = Some(v);
                }
            }
            "--location" | "-l" => {
                out.location = match value(&mut it, &inline, "--location")?.as_str() {
                    "last" => Location::Last,
                    "home" => Location::Home,
                    other => Location::Slurl(other.to_owned()),
                }
            }
            "--url" | "-url" | "--slurl" => out.location = Location::Slurl(value(&mut it, &inline, "--url")?),
            "--grid" => out.grid = Some(grid_uri(value(&mut it, &inline, "--grid")?)),
            "--loginuri" => out.grid = Some(value(&mut it, &inline, "--loginuri")?),
            "--language" => out.language = Some(value(&mut it, &inline, "--language")?),
            "--drawdistance" => {
                let v: f32 = value(&mut it, &inline, "--drawdistance")?
                    .parse()
                    .map_err(|_| "--drawdistance needs a number of metres".to_owned())?;
                if !v.is_finite() {
                    return Err("--drawdistance needs a finite number of metres".to_owned());
                }
                out.far = Some(v.clamp(32.0, 1024.0));
            }
            "--bandwidth" => {
                let v: f32 = value(&mut it, &inline, "--bandwidth")?
                    .parse()
                    .map_err(|_| "--bandwidth needs kbps".to_owned())?;
                out.bandwidth = Some(v);
            }
            "--rlva" => out.rlva = true,
            "--offline" => out.offline = true,
            other if !other.starts_with('-') && is_slurl(&arg) => out.location = Location::Slurl(arg),
            _ if !arg.starts_with('-') && out.account.is_none() => out.account = Some(arg),
            _ if !arg.starts_with('-') => {
                return Err("unexpected positional argument; use --url for a SLurl".into());
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(Parsed::Run(Box::new(out)))
}

pub(crate) fn grid_uri(value: String) -> String {
    match value.trim().to_ascii_lowercase().as_str() {
        "agni" | "secondlife" | "second life" | "sl" | "main" | "util.agni.lindenlab.com" => aurora_net::login::SL_MAIN_GRID.to_owned(),
        "aditi" | "beta" | "secondlife_beta" | "util.aditi.lindenlab.com" => aurora_net::login::SL_BETA_GRID.to_owned(),
        _ => value,
    }
}

fn is_slurl(value: &str) -> bool {
    let value = value.to_ascii_lowercase();
    value.starts_with("secondlife://")
        || value.starts_with("hop://")
        || value.starts_with("http://maps.secondlife.com/")
        || value.starts_with("https://maps.secondlife.com/")
}

fn value(args: &mut std::iter::Peekable<std::vec::IntoIter<String>>, inline: &Option<String>, name: &str) -> Result<String, String> {
    inline
        .clone()
        .or_else(|| args.next_if(|value| !value.starts_with('-')))
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("{name} needs a value"))
}

fn language_override(args: &[String]) -> Option<String> {
    let mut language = None;
    let mut args = args.iter().peekable();
    while let Some(arg) = args.next() {
        if let Some(value) = arg.strip_prefix("--language=") {
            language = Some(value.to_owned());
        } else if arg == "--language" {
            language = args.next_if(|value| !value.starts_with('-')).map(|value| value.to_string());
        }
    }
    language
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(v: &[&str]) -> Args {
        match parse(v.iter().map(|s| s.to_string())).unwrap() {
            Parsed::Run(a) => *a,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn flags() {
        let a = run(&[
            "--account",
            "Jane Doe",
            "--profile=jane",
            "--location",
            "home",
            "--drawdistance",
            "10",
            "--rlva",
        ]);
        assert_eq!(a.account.as_deref(), Some("Jane Doe"));
        assert_eq!(a.profile.as_deref(), Some("jane"));
        assert_eq!(a.location, Location::Home);
        assert_eq!(a.far, Some(32.0));
        assert!(a.rlva);
        let b = run(&["-l", "secondlife://Ahern/128/128/30", "-p", "/tmp/x"]);
        assert_eq!(b.location, Location::Slurl("secondlife://Ahern/128/128/30".into()));
        assert_eq!(b.profile_dir, Some(PathBuf::from("/tmp/x")));
    }

    #[test]
    fn viewer_style_flags_select_account_grid_and_location_without_cli_password() {
        let a = run(&[
            "--login",
            "Jane",
            "Doe",
            "--loginuri",
            "https://login.example.invalid",
            "--url",
            "secondlife://Ahern/128/128/30",
            "--language=fr",
        ]);
        assert_eq!(a.account.as_deref(), Some("Jane Doe"));
        assert_eq!(a.grid.as_deref(), Some("https://login.example.invalid"));
        assert_eq!(a.location, Location::Slurl("secondlife://Ahern/128/128/30".into()));
        assert_eq!(a.language.as_deref(), Some("fr"));
        let b = run(&["--grid=agni", "-url", "secondlife://Ahern/1/2/3"]);
        assert_eq!(b.grid.as_deref(), Some(aurora_net::login::SL_MAIN_GRID));
        assert_eq!(b.location, Location::Slurl("secondlife://Ahern/1/2/3".into()));
        assert_eq!(run(&["--grid", "aditi"]).grid.as_deref(), Some(aurora_net::login::SL_BETA_GRID));
        assert_eq!(
            run(&["https://maps.secondlife.com/secondlife/Ahern/1/2/3"]).location,
            Location::Slurl("https://maps.secondlife.com/secondlife/Ahern/1/2/3".into())
        );
        let c = run(&["--login", "Jane", "Resident"]);
        assert_eq!(c.account.as_deref(), Some("Jane Resident"));
        let d = run(&["jane.doe", "hop://Ahern/1/2/3"]);
        assert_eq!(d.account.as_deref(), Some("jane.doe"));
        assert_eq!(d.location, Location::Slurl("hop://Ahern/1/2/3".into()));
    }

    #[test]
    fn errors() {
        assert!(parse(["--bogus".to_string()]).is_err());
        assert!(parse(["--far".into(), "64".into()]).is_err());
        for value in ["NaN", "inf", "metres"] {
            assert!(parse([format!("--drawdistance={value}")]).is_err());
        }
        assert_eq!(run(&["--drawdistance=128"]).far, Some(128.0));
        assert_eq!(run(&["--drawdistance", "2048"]).far, Some(1024.0));
        assert!(parse(["--account".to_string()]).is_err());
        assert_eq!(parse(["--version".to_string()]).unwrap(), Parsed::Version);
        assert!(parse(["jane".into(), "doe".into()]).is_err());
        assert!(parse(["--login".into(), "Jane".into()]).is_err());
        let error = parse(["--login".into(), "Jane".into(), "Doe".into(), "secret".into()]).unwrap_err();
        assert!(!error.contains("secret"));
        assert!(parse(["--login".into(), "Jane".into(), "Doe".into(), "--account".into(), "other".into()]).is_err());
    }

    #[test]
    fn tui_positional_account() {
        assert_eq!(run(&["Jane Doe", "--rlva"]).account.as_deref(), Some("Jane Doe"));
        assert_eq!(run(&["jane.doe"]).account.as_deref(), Some("jane.doe"));
    }

    #[test]
    fn tui_help_keeps_language_override_even_if_it_follows_help() {
        assert_eq!(
            parse(["--language".into(), "fr".into(), "--help".into()]).unwrap(),
            Parsed::Help(Some("fr".into()))
        );
        assert_eq!(
            parse(["--help".into(), "--language=ja".into()]).unwrap(),
            Parsed::Help(Some("ja".into()))
        );
    }
}
