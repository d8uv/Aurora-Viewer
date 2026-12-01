// Original copyright notices of the code this file ports or follows, from the
// Second Life viewer and Firestorm sources (indra/):
//   newview/llcallingcard.cpp, newview/llavataractions.cpp
//     Copyright (C) 2010, Linden Research, Inc.
//     originally LGPL 2.1 only
// Firestorm's changes to these sources: Copyright (C) The Phoenix Firestorm
// Project, Inc. Translated to Rust and modified by the Aurora Viewer
// contributors from October 2026 on (dates in the Git history). LGPL 2.1 code
// is distributed here under GPL-3.0-or-later.
// See NOTICE.md.

//! The friends list (LLAvatarTracker): the login's buddy list, then the
//! online notifications, new friendships and their ends.

use aurora_llsd::Llsd;
use std::collections::HashMap;
use uuid::Uuid;

/// LLRelationship::GRANT_ONLINE_STATUS.
const GRANT_ONLINE_STATUS: i32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Friend {
    pub online: bool,
    /// What we grant them, and what they grant us (LLRelationship rights).
    pub rights_given: i32,
    pub rights_has: i32,
}

impl Friend {
    /// Whether their online status reaches us at all.
    pub fn status_shown(&self) -> bool {
        self.rights_has & GRANT_ONLINE_STATUS != 0
    }
}

#[derive(Debug, Default)]
pub struct Friends {
    map: HashMap<Uuid, Friend>,
}

impl Friends {
    /// The login reply's `buddy-list` (LLAvatarTracker::addBuddyList).
    /// Everyone starts offline: the simulator sends OnlineNotification for
    /// the friends who are on.
    pub fn from_login(raw: &Llsd) -> Friends {
        let mut f = Friends::default();
        for b in raw["buddy-list"].as_array() {
            let id = b["buddy_id"].as_uuid();
            if !id.is_nil() {
                f.map.insert(
                    id,
                    Friend {
                        online: false,
                        rights_given: b["buddy_rights_given"].as_i32(),
                        rights_has: b["buddy_rights_has"].as_i32(),
                    },
                );
            }
        }
        f
    }

    pub fn ids(&self) -> impl Iterator<Item = Uuid> + '_ {
        self.map.keys().copied()
    }

    pub fn get(&self, id: Uuid) -> Option<Friend> {
        self.map.get(&id).copied()
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// OnlineNotification / OfflineNotification. Returns the friends whose
    /// state changed.
    pub fn set_online(&mut self, ids: &[Uuid], online: bool) -> Vec<Uuid> {
        let mut changed = Vec::new();
        for id in ids {
            if let Some(f) = self.map.get_mut(id)
                && f.online != online
            {
                f.online = online;
                changed.push(*id);
            }
        }
        changed
    }

    /// LLAvatarTracker::formFriendship: both see each other online.
    pub fn form(&mut self, id: Uuid) {
        if !id.is_nil() {
            self.map.entry(id).or_insert(Friend {
                online: false,
                rights_given: GRANT_ONLINE_STATUS,
                rights_has: GRANT_ONLINE_STATUS,
            });
        }
    }

    pub fn remove(&mut self, id: Uuid) -> bool {
        self.map.remove(&id).is_some()
    }

    /// LLAvatarActions::canRequestTeleport: anyone but a friend not known
    /// to be online.
    pub fn can_request_teleport(&self, id: Uuid) -> bool {
        self.map.get(&id).is_none_or(|f| f.online)
    }

    /// Online friends first, then by name.
    pub fn sorted(&self, name: impl Fn(Uuid) -> String) -> Vec<Uuid> {
        let mut rows: Vec<(bool, String, Uuid)> = self.map.iter().map(|(id, f)| (!f.online, name(*id).to_lowercase(), *id)).collect();
        rows.sort();
        rows.into_iter().map(|(_, _, id)| id).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buddy(id: Uuid, has: i32) -> Llsd {
        let mut m = aurora_llsd::Map::new();
        m.insert("buddy_id".to_owned(), id.into());
        m.insert("buddy_rights_given".to_owned(), 1.into());
        m.insert("buddy_rights_has".to_owned(), has.into());
        m.into()
    }

    #[test]
    fn tui_friends_from_login_and_online_state() {
        let (a, b, c) = (Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3));
        let mut raw = aurora_llsd::Map::new();
        raw.insert(
            "buddy-list".to_owned(),
            vec![buddy(a, 1), buddy(b, 0), buddy(Uuid::nil(), 1)].into(),
        );
        let raw: Llsd = raw.into();
        let mut f = Friends::from_login(&raw);
        assert_eq!(f.len(), 2);
        assert!(f.get(a).is_some_and(|x| x.status_shown()));
        assert!(f.get(b).is_some_and(|x| !x.status_shown()));
        // Offline friends cannot be asked; strangers can.
        assert!(!f.can_request_teleport(a));
        assert!(f.can_request_teleport(c));
        assert_eq!(f.set_online(&[a, c], true), vec![a]);
        assert!(f.can_request_teleport(a));
        let names = |id: Uuid| if id == a { "Zed".into() } else { "Amy".into() };
        assert_eq!(f.sorted(names), vec![a, b]);
        f.form(c);
        assert!(!f.can_request_teleport(c));
        assert!(f.remove(c));
    }
}
