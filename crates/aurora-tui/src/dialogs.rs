// Original copyright notices of the code this file ports or follows, from the
// Second Life viewer and Firestorm sources (indra/):
//   newview/llimprocessing.cpp, newview/llviewermessage.cpp,
//   newview/llscriptfloater.cpp, newview/lltoastscripttextbox.cpp,
//   llmessage/llinstantmessage.h
//     Copyright (C) 2009-2018, Linden Research, Inc.
//     originally LGPL 2.1 only
// Firestorm's changes to these sources: Copyright (C) The Phoenix Firestorm
// Project, Inc. Translated to Rust and modified by the Aurora Viewer
// contributors from October 2026 on (dates in the Git history). LGPL 2.1 code
// is distributed here under GPL-3.0-or-later.
// See NOTICE.md.

//! The queue of things waiting on an answer: script menus (llDialog),
//! text boxes (llTextBox), links (llLoadURL), permission questions, inventory offers, teleport
//! lures and group invitations. The answers are the same messages as the
//! desktop viewer's `world/notifications.rs`.

use aurora_net::NetCommand;
use std::collections::VecDeque;
use std::net::SocketAddr;
use uuid::Uuid;

/// IM dialog numbers (EInstantMessage, llinstantmessage.h).
pub mod im {
    pub const NOTHING_SPECIAL: u8 = 0;
    pub const MESSAGEBOX: u8 = 1;
    pub const GROUP_INVITATION: u8 = 3;
    pub const INVENTORY_OFFERED: u8 = 4;
    pub const INVENTORY_ACCEPTED: u8 = 5;
    pub const INVENTORY_DECLINED: u8 = 6;
    pub const GROUP_INVITATION_ACCEPT: u8 = 7;
    pub const GROUP_INVITATION_DECLINE: u8 = 8;
    pub const TASK_INVENTORY_OFFERED: u8 = 9;
    pub const TASK_INVENTORY_ACCEPTED: u8 = 10;
    pub const TASK_INVENTORY_DECLINED: u8 = 11;
    pub const SESSION_GROUP_START: u8 = 15;
    pub const SESSION_SEND: u8 = 17;
    pub const SESSION_LEAVE: u8 = 18;
    pub const FROM_TASK: u8 = 19;
    pub const BUSY_AUTO_RESPONSE: u8 = 20;
    pub const CONSOLE_AND_CHAT_HISTORY: u8 = 21;
    pub const LURE_USER: u8 = 22;
    pub const LURE_DECLINED: u8 = 24;
    pub const GODLIKE_LURE_USER: u8 = 25;
    pub const TELEPORT_REQUEST: u8 = 26;
    pub const GROUP_NOTICE: u8 = 32;
    pub const FRIENDSHIP_OFFERED: u8 = 38;
    pub const FRIENDSHIP_ACCEPTED: u8 = 39;
    pub const TYPING_START: u8 = 41;
    pub const TYPING_STOP: u8 = 42;
}

/// llTextBox arrives as a menu with this one button (LLScriptFloater).
pub const TEXTBOX_MAGIC: &str = "!!llTextBox!!";

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Menu {
        sender: SocketAddr,
        object: Uuid,
        channel: i32,
        buttons: Vec<String>,
    },
    TextBox {
        sender: SocketAddr,
        object: Uuid,
        channel: i32,
    },
    /// process_load_url / callback_load_url: open only on confirmation.
    Url {
        url: String,
    },
    Question {
        task: Uuid,
        item: Uuid,
        questions: i32,
        region: u64,
    },
    Offer {
        from: Uuid,
        transaction: Uuid,
        task: bool,
        asset_type: i8,
    },
    Lure {
        from: Uuid,
        lure: Uuid,
        godlike: bool,
    },
    TeleportRequest {
        from: Uuid,
    },
    GroupInvite {
        group: Uuid,
        transaction: Uuid,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Prompt {
    pub id: u64,
    pub title: String,
    pub body: String,
    pub kind: Kind,
}

/// SL's menu layout (LLScriptFloater / llDialog): buttons fill the bottom
/// row first, three per row, left to right. Returns rows top to bottom with
/// each button's index.
pub fn menu_rows(count: usize) -> Vec<Vec<usize>> {
    let count = count.min(12);
    let mut rows: Vec<Vec<usize>> = (0..count).collect::<Vec<_>>().chunks(3).map(<[usize]>::to_vec).collect();
    rows.reverse();
    rows
}

/// `1`..`9`, `0`, `a`, `b` for buttons 0..11.
pub fn hotkey(index: usize) -> char {
    match index {
        0..=8 => (b'1' + index as u8) as char,
        9 => '0',
        10 => 'a',
        _ => 'b',
    }
}

pub fn index_of_key(c: char) -> Option<usize> {
    match c {
        '1'..='9' => Some(c as usize - '1' as usize),
        '0' => Some(9),
        'a' => Some(10),
        'b' => Some(11),
        _ => None,
    }
}

/// An explicit Yes/No script menu has an unambiguous default and decline.
pub fn yes_no(buttons: &[String]) -> Option<(usize, usize)> {
    if buttons.len() != 2 {
        return None;
    }
    let yes = buttons.iter().position(|label| label.trim().eq_ignore_ascii_case("yes"))?;
    let no = buttons.iter().position(|label| label.trim().eq_ignore_ascii_case("no"))?;
    Some((yes, no))
}

/// The answer chosen for a prompt.
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    Button(usize),
    Text(String),
    Yes,
    No,
    /// Closed without an answer (a menu's "Ignore").
    Ignore,
}

#[derive(Default)]
pub struct Queue {
    pub items: VecDeque<Prompt>,
    next_id: u64,
}

impl Queue {
    pub fn push(&mut self, title: String, body: String, kind: Kind) -> u64 {
        self.next_id += 1;
        // A newer menu from the same object on the same channel replaces the
        // older one, as LLScriptFloater does for a script's dialog.
        if let Kind::Menu { object, channel, .. } | Kind::TextBox { object, channel, .. } = &kind {
            let (o, c) = (*object, *channel);
            self.items.retain(|p| !matches!(&p.kind, Kind::Menu { object, channel, .. } | Kind::TextBox { object, channel, .. } if *object == o && *channel == c));
        }
        self.items.push_back(Prompt {
            id: self.next_id,
            title,
            body,
            kind,
        });
        self.next_id
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn take(&mut self, id: u64) -> Option<Prompt> {
        let at = self.items.iter().position(|p| p.id == id)?;
        self.items.remove(at)
    }
}

/// The messages that answer `prompt`. `offer_folder` is the destination of
/// an accepted inventory offer.
pub fn answer(prompt: &Prompt, answer: &Answer, offer_folder: Uuid) -> Vec<NetCommand> {
    match (&prompt.kind, answer) {
        (
            Kind::Menu {
                sender,
                object,
                channel,
                buttons,
            },
            Answer::Button(i),
        ) => buttons
            .get(*i)
            .map(|label| NetCommand::ScriptDialogReply {
                sender: Some(*sender),
                object_id: *object,
                channel: *channel,
                index: *i as i32,
                label: label.clone(),
            })
            .into_iter()
            .collect(),
        (Kind::TextBox { sender, object, channel }, Answer::Text(text)) => vec![NetCommand::ScriptDialogReply {
            sender: Some(*sender),
            object_id: *object,
            channel: *channel,
            index: 0,
            label: text.clone(),
        }],
        (
            Kind::Question {
                task,
                item,
                questions,
                region,
            },
            Answer::Yes | Answer::No,
        ) => vec![NetCommand::ScriptAnswer {
            task_id: *task,
            item_id: *item,
            questions: if *answer == Answer::Yes { *questions } else { 0 },
            region: *region,
        }],
        (
            Kind::Offer {
                from, transaction, task, ..
            },
            Answer::Yes | Answer::No,
        ) => {
            let accept = *answer == Answer::Yes;
            let dialog = match (task, accept) {
                (false, true) => im::INVENTORY_ACCEPTED,
                (false, false) => im::INVENTORY_DECLINED,
                (true, true) => im::TASK_INVENTORY_ACCEPTED,
                (true, false) => im::TASK_INVENTORY_DECLINED,
            };
            vec![NetCommand::SendImDialog {
                to: *from,
                dialog,
                id: *transaction,
                message: String::new(),
                bucket: if accept { offer_folder.as_bytes().to_vec() } else { Vec::new() },
            }]
        }
        (Kind::Lure { lure, godlike, .. }, Answer::Yes) => vec![NetCommand::AcceptLure {
            lure_id: *lure,
            godlike: *godlike,
        }],
        (Kind::Lure { from, lure, .. }, Answer::No) => vec![NetCommand::SendImDialog {
            to: *from,
            dialog: im::LURE_DECLINED,
            id: *lure,
            message: String::new(),
            bucket: Vec::new(),
        }],
        (Kind::GroupInvite { group, transaction }, Answer::Yes | Answer::No) => vec![NetCommand::SendImDialog {
            to: *group,
            dialog: if *answer == Answer::Yes {
                im::GROUP_INVITATION_ACCEPT
            } else {
                im::GROUP_INVITATION_DECLINE
            },
            id: *transaction,
            message: String::new(),
            bucket: Vec::new(),
        }],
        _ => Vec::new(),
    }
}

/// The resident offer's bucket: asset type, then the offered id.
pub fn offered_object(bucket: &[u8]) -> Option<(i8, Uuid)> {
    let (asset_type, id) = bucket.split_first()?;
    let id = Uuid::from_slice(id).ok().filter(|id| !id.is_nil())?;
    Some((*asset_type as i8, id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tui_menu_layout_is_bottom_up() {
        assert_eq!(menu_rows(12), vec![vec![9, 10, 11], vec![6, 7, 8], vec![3, 4, 5], vec![0, 1, 2]]);
        assert_eq!(menu_rows(4), vec![vec![3], vec![0, 1, 2]]);
        assert!(menu_rows(0).is_empty());
        for i in 0..12 {
            assert_eq!(index_of_key(hotkey(i)), Some(i));
        }
    }

    #[test]
    fn tui_answers() {
        let sender: SocketAddr = ([127, 0, 0, 1], 1).into();
        let mut q = Queue::default();
        let obj = Uuid::from_u128(5);
        let a = q.push(
            "Menu".into(),
            String::new(),
            Kind::Menu {
                sender,
                object: obj,
                channel: -3,
                buttons: vec!["A".into(), "B".into()],
            },
        );
        let b = q.push(
            "Menu".into(),
            String::new(),
            Kind::Menu {
                sender,
                object: obj,
                channel: -3,
                buttons: vec!["C".into()],
            },
        );
        assert_eq!(q.len(), 1, "same object and channel replaces the menu");
        assert!(q.take(a).is_none());
        let p = q.take(b).unwrap();
        let cmds = answer(&p, &Answer::Button(0), Uuid::nil());
        assert!(matches!(&cmds[..], [NetCommand::ScriptDialogReply { channel: -3, label, index: 0, .. }] if label == "C"));
        assert!(answer(&p, &Answer::Button(5), Uuid::nil()).is_empty());
        let offer = Prompt {
            id: 1,
            title: String::new(),
            body: String::new(),
            kind: Kind::Offer {
                from: Uuid::from_u128(1),
                transaction: Uuid::from_u128(2),
                task: false,
                asset_type: 7,
            },
        };
        let folder = Uuid::from_u128(3);
        assert!(matches!(&answer(&offer, &Answer::Yes, folder)[..],
            [NetCommand::SendImDialog { dialog: im::INVENTORY_ACCEPTED, bucket, .. }] if bucket == folder.as_bytes()));
        assert!(matches!(&answer(&offer, &Answer::No, folder)[..],
            [NetCommand::SendImDialog { dialog: im::INVENTORY_DECLINED, bucket, .. }] if bucket.is_empty()));
    }
}
