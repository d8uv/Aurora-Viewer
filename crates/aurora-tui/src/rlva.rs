// Original copyright notices of the code this file ports or follows, from the
// Second Life viewer and Firestorm sources (indra/):
//   newview/rlvcommon.cpp, newview/rlvactions.cpp
//     Copyright (c) 2009-2020, Kitty Barnett
//     originally LGPL 2.1
//   newview/rlvhandler.cpp
//     Copyright (c) 2009-2018, Kitty Barnett
//     originally LGPL 2.1
// Firestorm's changes to these sources: Copyright (C) The Phoenix Firestorm
// Project, Inc. Translated to Rust and modified by the Aurora Viewer
// contributors from October 2026 on (dates in the Git history). LGPL 2.1 code
// is distributed here under GPL-3.0-or-later.
// See NOTICE.md.

//! The RLVa subset a chat sidekick needs, with the replies and command
//! syntax of the desktop viewer's `world/rlva`: version queries, chat
//! restrictions (`@sendchat`, `@redirchat`, `@sendim`), sitting
//! (`@sit:<uuid>=force`, `@unsit`, `@getsitid`), teleports (`@tpto`,
//! `@tploc`, `@tplure`) and `@clear`. Off by default, like the desktop's
//! RestrainedLove setting. Commands this subset does not know are answered
//! like any unknown command: ignored.

use std::collections::{BTreeSet, HashMap};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    Reply {
        channel: i32,
        text: String,
    },
    Sit(Uuid),
    Unsit,
    /// A global position, in metres.
    Teleport {
        x: f64,
        y: f64,
        z: f64,
    },
}

#[derive(Debug, Clone, PartialEq)]
enum Param {
    Add,
    Remove,
    Force,
    Reply(i32),
}

#[derive(Default)]
pub struct Rlva {
    pub enabled: bool,
    /// Per object: the `behaviour[:option]` restrictions it holds.
    held: HashMap<Uuid, BTreeSet<String>>,
}

/// RlvCommand: `behaviour[:option][=param]`.
fn parse(cmd: &str) -> Option<(String, String, Param)> {
    let (head, param) = cmd.split_once('=').unwrap_or((cmd, ""));
    let (behaviour, option) = head.split_once(':').unwrap_or((head, ""));
    // `@clear[=filter]`: the filter is the text after `=`, not a parameter.
    if behaviour.trim().eq_ignore_ascii_case("clear") {
        return Some(("clear".to_owned(), param.trim().to_owned(), Param::Remove));
    }
    let param = match param {
        "n" | "add" => Param::Add,
        "y" | "rem" => Param::Remove,
        "force" => Param::Force,
        p => Param::Reply(p.parse().ok()?),
    };
    Some((behaviour.trim().to_lowercase(), option.trim().to_owned(), param))
}

impl Rlva {
    pub fn new(enabled: bool) -> Self {
        Rlva {
            enabled,
            held: HashMap::new(),
        }
    }

    fn has(&self, behaviour: &str) -> bool {
        self.held.values().any(|s| s.contains(behaviour))
    }

    fn options(&self, behaviour: &str) -> impl Iterator<Item = &str> {
        let prefix = format!("{behaviour}:");
        self.held
            .values()
            .flat_map(|s| s.iter())
            .filter_map(move |r| r.strip_prefix(prefix.as_str()))
            .collect::<Vec<_>>()
            .into_iter()
    }

    pub fn active(&self) -> bool {
        self.enabled && self.held.values().any(|s| !s.is_empty())
    }

    pub fn count(&self) -> usize {
        self.held.values().map(BTreeSet::len).sum()
    }

    /// An owner-say line of one of our objects. `sitting_on` answers
    /// `@getsitid`. Returns None when the line is not an RLV command.
    pub fn handle(&mut self, object: Uuid, message: &str, sitting_on: Option<Uuid>) -> Option<Vec<Effect>> {
        if !self.enabled {
            return None;
        }
        let body = message.strip_prefix('@')?;
        let mut out = Vec::new();
        for cmd in body.split(',') {
            let Some((behaviour, option, param)) = parse(cmd) else {
                continue;
            };
            let key = if option.is_empty() {
                behaviour.clone()
            } else {
                format!("{behaviour}:{option}")
            };
            match (behaviour.as_str(), param) {
                ("clear", _) => {
                    if let Some(set) = self.held.get_mut(&object) {
                        set.retain(|r| !r.contains(option.as_str()));
                    }
                }
                ("version" | "versionnew", Param::Reply(channel)) => out.push(Effect::Reply {
                    channel,
                    text: format!(
                        "{} viewer v3.4.3 (RLVa 2.4.2)",
                        if behaviour == "version" {
                            "RestrainedLife"
                        } else {
                            "RestrainedLove"
                        }
                    ),
                }),
                ("versionnum", Param::Reply(channel)) => out.push(Effect::Reply {
                    channel,
                    text: match option.as_str() {
                        "" => "3040300",
                        "impl" => "2040213",
                        _ => "",
                    }
                    .into(),
                }),
                ("getsitid", Param::Reply(channel)) => out.push(Effect::Reply {
                    channel,
                    text: sitting_on.unwrap_or_default().to_string(),
                }),
                ("getstatus", Param::Reply(channel)) => {
                    let list = self
                        .held
                        .get(&object)
                        .into_iter()
                        .flatten()
                        .filter(|r| r.starts_with(option.as_str()));
                    out.push(Effect::Reply {
                        channel,
                        text: list.map(|r| format!("/{r}")).collect(),
                    });
                }
                ("sit", Param::Force) => {
                    if let Ok(id) = Uuid::parse_str(&option)
                        && !self.has("sit")
                        && !(sitting_on.is_some() && self.has("unsit"))
                    {
                        out.push(Effect::Sit(id));
                    }
                }
                ("unsit", Param::Force) => {
                    if !self.has("unsit") {
                        out.push(Effect::Unsit);
                    }
                }
                ("tpto", Param::Force) => {
                    let v: Vec<f64> = option.split('/').filter_map(|p| p.trim().parse().ok()).collect();
                    if v.len() == 3 && !self.has("tploc") && !(sitting_on.is_some() && self.has("unsit")) {
                        out.push(Effect::Teleport { x: v[0], y: v[1], z: v[2] });
                    }
                }
                (_, Param::Add) => {
                    self.held.entry(object).or_default().insert(key);
                }
                (_, Param::Remove) => {
                    if let Some(set) = self.held.get_mut(&object) {
                        set.remove(&key);
                    }
                }
                _ => {}
            }
        }
        self.held.retain(|_, s| !s.is_empty());
        Some(out)
    }

    /// An object is gone (detached or killed): its restrictions go with it.
    pub fn forget(&mut self, object: Uuid) {
        self.held.remove(&object);
    }

    /// RlvActions::canSendChat / redirchat: where a line for channel 0 goes,
    /// or None when it may not be sent. Emotes are cut at the first quote
    /// under @sendchat (rlvhandler.cpp, filterChat).
    pub fn route_local(&self, text: &str, emote: bool) -> Option<(Vec<i32>, String)> {
        if !self.enabled {
            return Some((vec![0], text.to_owned()));
        }
        let redirect: Vec<i32> = self
            .options(if emote { "rediremote" } else { "redirchat" })
            .filter_map(|c| c.parse().ok())
            .collect();
        if !redirect.is_empty() {
            return Some((redirect, text.to_owned()));
        }
        if self.has("sendchat") {
            if !emote {
                return None;
            }
            let cut = text.find('"').map_or(text, |at| &text[..at]);
            return Some((vec![0], cut.trim_end().to_owned()));
        }
        Some((vec![0], text.to_owned()))
    }

    pub fn can_send_channel(&self, channel: i32) -> bool {
        !self.enabled || !self.has("sendchannel") || self.options("sendchannel").any(|c| c.parse() == Ok(channel))
    }

    pub fn can_im(&self, to: Uuid) -> bool {
        !self.enabled || !self.has("sendim") || self.options("sendim").any(|o| Uuid::parse_str(o) == Ok(to))
    }

    pub fn can_recv_im(&self, from: Uuid) -> bool {
        !self.enabled || !self.has("recvim") || self.options("recvim").any(|o| Uuid::parse_str(o) == Ok(from))
    }

    pub fn can_pay(&self) -> bool {
        !self.enabled || !self.has("pay")
    }

    pub fn can_unsit(&self) -> bool {
        !self.enabled || !self.has("unsit")
    }

    pub fn can_sit(&self) -> bool {
        !self.enabled || !self.has("sit")
    }

    pub fn can_teleport(&self) -> bool {
        !self.enabled || !(self.has("tploc") || self.has("tplm"))
    }

    pub fn can_accept_lure(&self) -> bool {
        !self.enabled || !self.has("tplure")
    }

    pub fn can_accept_teleport_request(&self, from: Uuid) -> bool {
        !self.enabled || !self.has("tprequest") || self.options("tprequest").any(|id| Uuid::parse_str(id) == Ok(from))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tui_rlva_version_and_restrictions() {
        let obj = Uuid::from_u128(7);
        let mut r = Rlva::new(true);
        let e = r.handle(obj, "@versionnum=1234,sendchat=n,redirchat:5=add", None).unwrap();
        assert_eq!(
            e,
            vec![Effect::Reply {
                channel: 1234,
                text: "3040300".into()
            }]
        );
        assert_eq!(r.route_local("hello", false), Some((vec![5], "hello".into())));
        r.handle(obj, "@redirchat:5=rem", None);
        assert_eq!(r.route_local("hello", false), None);
        assert_eq!(r.route_local("waves \"hi\"", true), Some((vec![0], "waves".into())));
        r.handle(obj, "@unsit=n", None);
        let sit = Uuid::from_u128(9);
        assert!(
            r.handle(obj, &format!("@sit:{sit}=force,unsit=force"), Some(Uuid::from_u128(1)))
                .unwrap()
                .is_empty()
        );
        r.handle(obj, "@sendchat=n,unsit=n", None);
        r.handle(obj, "@clear=send", None);
        assert_eq!(r.count(), 1);
        r.handle(obj, "@clear", None);
        assert!(!r.active());
        assert_eq!(r.handle(obj, &format!("@sit:{sit}=force"), None).unwrap(), vec![Effect::Sit(sit)]);
        assert!(Rlva::new(false).handle(obj, "@versionnum=1", None).is_none());
    }
}
