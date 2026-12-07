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
    pub far: Option<f32>,
    pub bandwidth: Option<f32>,
    pub rlva: bool,
    pub offline: bool,
}

#[derive(Debug, PartialEq)]
pub enum Parsed {
    Run(Box<Args>),
    Version,
    Help,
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
    let mut out = Args::default();
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f.to_owned(), Some(v.to_owned())),
            _ => (arg.clone(), None),
        };
        let mut value = |name: &str| -> Result<String, String> {
            inline
                .clone()
                .or_else(|| it.next())
                .filter(|v| !v.is_empty())
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match flag.as_str() {
            "--version" | "-V" => return Ok(Parsed::Version),
            "--help" | "-h" => return Ok(Parsed::Help),
            "--notices" => return Ok(Parsed::Notices),
            "--account" | "-a" => out.account = Some(value("--account")?),
            "--profile" | "-p" => {
                let v = value("--profile")?;
                // A path names the folder itself; a bare word names a profile
                // under the standard data folders.
                if v.contains('/') || v.contains('\\') {
                    out.profile_dir = Some(PathBuf::from(v));
                } else {
                    out.profile = Some(v);
                }
            }
            "--location" | "-l" => {
                out.location = match value("--location")?.as_str() {
                    "last" => Location::Last,
                    "home" => Location::Home,
                    other => Location::Slurl(other.to_owned()),
                }
            }
            "--grid" => out.grid = Some(value("--grid")?),
            "--far" => {
                let v: f32 = value("--far")?.parse().map_err(|_| "--far needs a number of metres".to_owned())?;
                out.far = Some(v.clamp(32.0, 1024.0));
            }
            "--bandwidth" => {
                let v: f32 = value("--bandwidth")?.parse().map_err(|_| "--bandwidth needs kbps".to_owned())?;
                out.bandwidth = Some(v);
            }
            "--rlva" => out.rlva = true,
            "--offline" => out.offline = true,
            other if !other.starts_with('-') && out.account.is_none() => out.account = Some(arg),
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(Parsed::Run(Box::new(out)))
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
            "--far",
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
    fn errors() {
        assert!(parse(["--bogus".to_string()]).is_err());
        assert!(parse(["--account".to_string()]).is_err());
        assert_eq!(parse(["--version".to_string()]).unwrap(), Parsed::Version);
        assert!(parse(["jane".into(), "doe".into()]).is_err());
    }

    #[test]
    fn tui_positional_account() {
        assert_eq!(run(&["Jane Doe", "--rlva"]).account.as_deref(), Some("Jane Doe"));
        assert_eq!(run(&["jane.doe"]).account.as_deref(), Some("jane.doe"));
    }
}
