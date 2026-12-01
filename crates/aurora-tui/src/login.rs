// Original copyright notices of the code this file ports or follows, from the
// Second Life viewer and Firestorm sources (indra/):
//   newview/lllogininstance.cpp, newview/llstartup.cpp
//     Copyright (C) 2010, Linden Research, Inc.
//     originally LGPL 2.1 only
// Firestorm's changes to these sources: Copyright (C) The Phoenix Firestorm
// Project, Inc. Translated to Rust and modified by the Aurora Viewer
// contributors from October 2026 on (dates in the Git history). LGPL 2.1 code
// is distributed here under GPL-3.0-or-later.
// See NOTICE.md.

//! The login, in the plain terminal before the full-screen UI starts: the
//! same request and the same answers to the login server's questions
//! (MFA, Terms of Service, critical message, a previous session still
//! logging out, another login server) as the desktop's login screen
//! (LLLoginInstance::handleLoginFailure). Started only by the person at the
//! keyboard: nothing here logs in on its own.

use crate::auth;
use crate::cli::Location;
use aurora_i18n::tr;
use aurora_net::login::{LastExec, Platform};
use aurora_net::{LoginRequest, LoginResponse, NetClient, NetCommand, NetEvent, StartLocation};
use std::io::{self, Write};
use std::sync::Arc;
use std::time::Duration;

/// LLLoginInstance's "presence" wait before trying again.
const PREVIOUS_SESSION_WAIT: Duration = Duration::from_secs(60);

pub fn start_location(location: &Location) -> Result<StartLocation, String> {
    Ok(match location {
        Location::Last => StartLocation::Last,
        Location::Home => StartLocation::Home,
        Location::Slurl(s) => {
            let p = crate::slurl::parse(s).ok_or_else(|| tr!("tui-not-slurl", slurl = s.as_str()))?;
            StartLocation::Region {
                name: p.region,
                x: p.x.clamp(0.0, 255.0) as u32,
                y: p.y.clamp(0.0, 255.0) as u32,
                z: p.z.max(0.0) as u32,
            }
        }
    })
}

fn platform() -> Platform {
    let release = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
    Platform::linux(release.trim())
}

fn say(text: &str) {
    let mut out = io::stdout();
    let _ = writeln!(out, "{text}");
    let _ = out.flush();
}

/// Logs in and returns the session, or Err when the user gave up or the
/// grid refused for good.
pub fn run(net: &NetClient, grid: &str, account: Option<String>, start: StartLocation) -> io::Result<Arc<LoginResponse>> {
    let username = match account {
        Some(a) if !a.trim().is_empty() => a,
        _ => auth::prompt_line(tr!("tui-login-account"))?,
    };
    let username = username.trim().to_owned();
    let mut stored = auth::load(grid, &username);
    let mut password = match &stored {
        Some(hash) => hash.clone(),
        None => auth::prompt_secret(tr!("tui-login-password"))?,
    };
    let mut mfa = auth::load_mfa(grid, &username).filter(|m| m.valid_at(auth::now()));
    let ids = machine_ids();
    let mut req = LoginRequest {
        login_uri: grid.to_owned(),
        username: username.clone(),
        password: String::new(),
        start,
        agree_to_tos: false,
        read_critical: false,
        mfa_token: String::new(),
        mfa_hash: mfa.as_ref().map(|m| m.hash.clone()).unwrap_or_default(),
        mac: ids.0,
        id0: ids.1,
        last_exec: LastExec::default(),
        platform: platform(),
        accepted_next_servers: Vec::new(),
        accepted_unencrypted: Vec::new(),
    };
    loop {
        req.password = password.clone();
        say(&tr!("tui-login-progress", name = username.as_str()));
        net.send(NetCommand::Login(Box::new(req.clone())));
        let failure = loop {
            let Ok((_, ev)) = net.events.recv() else {
                return Err(io::Error::other(tr!("tui-login-network-stopped")));
            };
            match ev {
                NetEvent::LoginProgress { message, .. } if !message.is_empty() => say(&format!("  {message}")),
                NetEvent::LoggedIn(l) => {
                    if stored.is_none() && auth::confirm(tr!("tui-login-remember"), false)? {
                        let hash = aurora_net::login::login_hash(grid, &password);
                        if !auth::store(grid, &username, &hash) {
                            say(tr!("tui-login-no-keyring"));
                        }
                    }
                    if let Some(hash) = l.mfa_hash.clone().filter(|h| !h.is_empty()) {
                        auth::store_mfa(grid, &username, &auth::MfaAuthorization::renewed(hash, mfa.as_ref(), auth::now()));
                    }
                    return Ok(l);
                }
                NetEvent::LoginFailed {
                    error,
                    mfa_required,
                    tos_required,
                    critical_required,
                    bad_credentials,
                    previous_session,
                    next_server,
                    unencrypted_server,
                } => {
                    break (
                        error,
                        mfa_required,
                        tos_required,
                        critical_required,
                        bad_credentials,
                        previous_session,
                        next_server,
                        unencrypted_server,
                    );
                }
                _ => {}
            }
        };
        let (error, mfa_required, tos, critical, bad, previous, next, plain) = failure;
        if mfa_required {
            if mfa.take().is_some() {
                auth::forget_mfa(grid, &username);
            }
            req.mfa_hash.clear();
            say(&error);
            req.mfa_token = auth::prompt_line(tr!("tui-login-mfa"))?.trim().to_owned();
        } else if tos {
            say(&error);
            if !auth::confirm(tr!("tui-login-tos"), false)? {
                return Err(io::Error::other(tr!("tui-login-tos-refused")));
            }
            req.agree_to_tos = true;
        } else if critical {
            say(&error);
            if !auth::confirm(tr!("tui-login-continue"), false)? {
                return Err(io::Error::other(tr!("tui-login-cancelled")));
            }
            req.read_critical = true;
        } else if previous {
            say(&error);
            say(&tr!("tui-login-retry", seconds = PREVIOUS_SESSION_WAIT.as_secs() as i64));
            std::thread::sleep(PREVIOUS_SESSION_WAIT);
        } else if let Some(server) = next {
            if !auth::confirm(&tr!("tui-login-next-server", server = server.as_str()), false)? {
                return Err(io::Error::other(tr!("tui-login-cancelled")));
            }
            req.accepted_next_servers.push(server);
        } else if let Some(server) = plain {
            if !auth::confirm(&tr!("tui-login-unencrypted", server = server.as_str()), false)? {
                return Err(io::Error::other(tr!("tui-login-cancelled")));
            }
            req.accepted_unencrypted.push(server);
        } else if bad {
            say(&error);
            if stored.take().is_some() {
                auth::forget(grid, &username);
            }
            password = auth::prompt_secret(tr!("tui-login-password"))?;
        } else {
            return Err(io::Error::other(error));
        }
    }
}

#[cfg(unix)]
#[path = "../../aurora-viewer/src/machine_id.rs"]
#[allow(dead_code)]
mod machine_id;

#[cfg(unix)]
fn machine_ids() -> (String, String) {
    let ids = machine_id::login_ids();
    (ids.mac, ids.id0)
}

#[cfg(not(unix))]
fn machine_ids() -> (String, String) {
    ("0".repeat(32), String::new())
}

/// Starts reading the login device ids in the background.
pub fn prepare() {
    #[cfg(unix)]
    machine_id::start();
}

/// A stand-in session for `--offline`: no grid, nothing sent.
pub fn offline() -> LoginResponse {
    LoginResponse {
        agent_id: uuid::Uuid::from_u128(1),
        session_id: uuid::Uuid::nil(),
        secure_session_id: uuid::Uuid::nil(),
        first_name: "Offline".into(),
        last_name: "Resident".into(),
        sim_ip: std::net::Ipv4Addr::LOCALHOST,
        sim_port: 0,
        circuit_code: 0,
        region_x: 256_000,
        region_y: 256_000,
        region_size_x: 256,
        region_size_y: 256,
        seed_capability: String::new(),
        look_at: glam::Vec3::X,
        message: String::new(),
        agent_appearance_service: String::new(),
        inventory_root: uuid::Uuid::nil(),
        mfa_hash: None,
        raw: aurora_llsd::Llsd::Undef,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tui_start_location_from_slurl() {
        match start_location(&Location::Slurl("secondlife://Ahern/12/300/25".into())).unwrap() {
            StartLocation::Region { name, x, y, z } => assert_eq!((name.as_str(), x, y, z), ("Ahern", 12, 255, 25)),
            _ => panic!(),
        }
        assert!(start_location(&Location::Slurl("https://example.com/x".into())).is_err());
    }
}
