// Original copyright notices of the code this file ports or follows, from the
// Second Life viewer and Firestorm sources (indra/):
//   newview/lllogininstance.cpp, newview/llsecapi.cpp
//     Copyright (C) 2010, Linden Research, Inc.
//     originally LGPL 2.1 only
// Firestorm's changes to these sources: Copyright (C) The Phoenix Firestorm
// Project, Inc. Translated to Rust and modified by the Aurora Viewer
// contributors from October 2026 on (dates in the Git history). LGPL 2.1 code
// is distributed here under GPL-3.0-or-later.
// See NOTICE.md.

//! Remembered login, shared with the desktop viewer: the same credential
//! store entries as `aurora-viewer/src/credentials.rs` (service "Aurora
//! Viewer" holds the `$1$` hash, "Aurora Viewer MFA" the second-factor
//! authorization, account `grid|username`), so a password remembered by one
//! viewer logs the other in. The password itself is never kept, and with no
//! store at hand (Linux without a Secret Service) nothing is kept: no
//! fallback file. On a headless machine, run a Secret Service (for example
//! `gnome-keyring-daemon --unlock` in the session) to remember logins.

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use std::io::{self, Write};

const SERVICE: &str = "Aurora Viewer";
const MFA_SERVICE: &str = "Aurora Viewer MFA";
const MFA_LIFETIME: u64 = 30 * 24 * 60 * 60;

/// Same JSON shape as the desktop's `MfaAuthorization`.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct MfaAuthorization {
    pub hash: String,
    expires_at: u64,
}

impl MfaAuthorization {
    pub fn renewed(hash: String, previous: Option<&Self>, now: u64) -> Self {
        Self {
            hash,
            // Reusing an authorization must not renew its 30-day lifetime.
            expires_at: previous.map_or_else(|| now.saturating_add(MFA_LIFETIME), |old| old.expires_at),
        }
    }

    pub fn valid_at(&self, now: u64) -> bool {
        !self.hash.is_empty() && self.hash.len() <= 16 * 1024 && now < self.expires_at && self.expires_at - now <= MFA_LIFETIME
    }
}

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_secs())
}

fn account(grid: &str, username: &str) -> String {
    format!("{}|{}", grid.trim(), username.trim().to_lowercase())
}

fn entry(service: &str, grid: &str, username: &str) -> Option<keyring::Entry> {
    if username.trim().is_empty() {
        return None;
    }
    keyring::Entry::new(service, &account(grid, username))
        .map_err(|e| log::warn!("credential store unavailable: {e}"))
        .ok()
}

/// `$1$` + 32 hex digits.
pub fn is_hash(s: &str) -> bool {
    s.len() == 35 && s.starts_with("$1$") && s[3..].bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn load(grid: &str, username: &str) -> Option<String> {
    match entry(SERVICE, grid, username)?.get_password() {
        Ok(h) if is_hash(&h) => Some(h),
        Ok(_) | Err(keyring::Error::NoEntry) => None,
        Err(err) => {
            log::warn!("remembered password unreadable: {err}");
            None
        }
    }
}

#[must_use]
pub fn store(grid: &str, username: &str, hash: &str) -> bool {
    if !is_hash(hash) {
        return false;
    }
    entry(SERVICE, grid, username).is_some_and(|e| {
        e.set_password(hash)
            .map_err(|err| log::warn!("password not remembered: {err}"))
            .is_ok()
    })
}

pub fn forget(grid: &str, username: &str) {
    if let Some(e) = entry(SERVICE, grid, username) {
        match e.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => {}
            Err(err) => log::warn!("remembered password not removed: {err}"),
        }
    }
}

pub fn load_mfa(grid: &str, username: &str) -> Option<MfaAuthorization> {
    let text = match entry(MFA_SERVICE, grid, username)?.get_password() {
        Ok(v) => v,
        Err(keyring::Error::NoEntry) => return None,
        Err(_) => {
            log::warn!("remembered MFA authorization unreadable");
            return None;
        }
    };
    serde_json::from_str::<MfaAuthorization>(&text).ok().filter(|a| a.valid_at(now()))
}

pub fn store_mfa(grid: &str, username: &str, authorization: &MfaAuthorization) {
    if !authorization.valid_at(now()) {
        return;
    }
    if let (Some(e), Ok(text)) = (entry(MFA_SERVICE, grid, username), serde_json::to_string(authorization))
        && e.set_password(&text).is_err()
    {
        log::warn!("MFA authorization not remembered");
    }
}

pub fn forget_mfa(grid: &str, username: &str) {
    if let Some(e) = entry(MFA_SERVICE, grid, username) {
        let _ = e.delete_credential();
    }
}

/// A line typed on the terminal (before the full-screen UI starts).
pub fn prompt_line(label: &str) -> io::Result<String> {
    prompt(label, true)
}

/// A secret typed without echo.
pub fn prompt_secret(label: &str) -> io::Result<String> {
    prompt(label, false)
}

pub fn confirm(label: &str, default: bool) -> io::Result<bool> {
    let answer = prompt_line(&format!("{label} [{}] ", if default { "Y/n" } else { "y/N" }))?;
    Ok(match answer.trim().to_lowercase().as_str() {
        "" => default,
        a => a.starts_with('y') || a.starts_with('o'),
    })
}

fn prompt(label: &str, echo: bool) -> io::Result<String> {
    let mut out = io::stdout();
    write!(out, "{label} ")?;
    out.flush()?;
    crossterm::terminal::enable_raw_mode()?;
    let result = (|| {
        let mut text = String::new();
        loop {
            let Event::Key(key) = event::read()? else { continue };
            if key.kind == KeyEventKind::Release {
                continue;
            }
            match key.code {
                KeyCode::Enter => return Ok(text),
                KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
                }
                KeyCode::Esc => return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled")),
                KeyCode::Backspace => {
                    if text.pop().is_some() && echo {
                        write!(out, "\x08 \x08")?;
                    }
                }
                KeyCode::Char(c) => {
                    text.push(c);
                    if echo {
                        write!(out, "{c}")?;
                    }
                }
                _ => {}
            }
            out.flush()?;
        }
    })();
    crossterm::terminal::disable_raw_mode()?;
    writeln!(out)?;
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mfa_lifetime_is_not_renewed() {
        let first = MfaAuthorization::renewed("h".into(), None, 100);
        assert!(first.valid_at(100 + MFA_LIFETIME - 1));
        assert!(!first.valid_at(100 + MFA_LIFETIME));
        let again = MfaAuthorization::renewed("h2".into(), Some(&first), 5000);
        assert_eq!(again.expires_at, first.expires_at);
        assert!(!MfaAuthorization::renewed(String::new(), None, 0).valid_at(1));
    }

    #[test]
    fn hashes() {
        assert!(is_hash(&format!("$1${}", "a".repeat(32))));
        assert!(!is_hash("password"));
        assert_eq!(account(" g ", "Jane Doe"), "g|jane doe");
    }
}
