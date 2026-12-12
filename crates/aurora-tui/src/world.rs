// Original copyright notices of the code this file ports or follows, from the
// Second Life viewer and Firestorm sources (indra/):
//   newview/fsradar.cpp, newview/fsradarentry.cpp
//     Copyright (c) 2013 Ansariel Hiller @ Second Life
//     originally LGPL 2.1 only
//   llmessage/llavatarname.cpp, llmessage/llavatarnamecache.cpp,
//   newview/llworld.cpp, newview/llvoavatar.cpp, newview/llvoavatarself.cpp,
//   newview/llviewermessage.cpp, newview/llhudtext.cpp
//     Copyright (C) 2010, Linden Research, Inc.
//     originally LGPL 2.1 only
// Firestorm's changes to these sources: Copyright (C) The Phoenix Firestorm
// Project, Inc. Translated to Rust and modified by the Aurora Viewer
// contributors from October 2026 on (dates in the Git history). LGPL 2.1 code
// is distributed here under GPL-3.0-or-later.
// See NOTICE.md.

//! What the sidekick keeps of the world: the conversation buffers, the
//! avatars around (FSRadar: full updates first, coarse locations for the
//! rest of the region), their three-level names (LLAvatarName /
//! LLAvatarNameCache) and the few object fields a text client uses (who sits
//! where, attachments, and their floating text for the titlers). No
//! geometry, texture, sound or particle is kept.

use crate::config::ListNameFormat;
use aurora_i18n::tr;
use aurora_net::objects::ObjectUpdate;
use aurora_net::{AvatarNameData, RegionHandle, handle_to_origin};
use glam::{DVec3, Quat, Vec3};
use std::collections::{HashMap, HashSet, VecDeque};
use uuid::Uuid;

pub(crate) mod chat_log {
    #[cfg(test)]
    pub use crate::chat_log::conversations;
    pub use crate::chat_log::{format, names, service, store};
}
pub(crate) use crate::chat_log::{avatar_names as names, inventory_offers, notifications, status, teleport_invites};
pub(crate) mod rlva {
    pub use crate::chat_log::legacy_strings;
}

/// Lines kept per buffer: enough scroll-back for a scene, bounded for the
/// Pi's dozen instances.
pub(crate) const MAX_LINES: usize = 1500;
/// CLICK_ACTION_SIT (lltool.h).
const CLICK_ACTION_SIT: u8 = 1;
/// CoarseLocationUpdate gives z / 4 in a byte: 255 (1020 m) means the
/// height is unknown (FSRadar's AVATAR_UNKNOWN_Z_OFFSET).
const COARSE_UNKNOWN_Z: f32 = 1020.0;
/// How far in front of an avatar a teleport to them lands, and how high
/// above their centre. Firestorm uses 0 m and 2 m
/// (FSTeleportToOffsetLateral / Vertical), which lands on their head; a
/// step in front, facing them, suits someone who cannot look around.
const IN_FRONT_DISTANCE: f32 = 1.5;
const IN_FRONT_HEIGHT: f32 = 0.5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Say,
    Emote,
    Own,
    Object,
    OwnerSay,
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeakerFmt {
    Plain,
    Whisper,
    Shout,
    AutoResponse,
}

impl SpeakerFmt {
    pub fn apply(self, complete: String) -> String {
        match self {
            Self::Plain => complete,
            Self::Whisper => tr!("tui-whispers", name = complete),
            Self::Shout => tr!("tui-shouts", name = complete),
            Self::AutoResponse => tr!("tui-auto-response", name = complete),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Line {
    pub time: String,
    pub who: String,
    pub speaker: Option<(Uuid, SpeakerFmt)>,
    pub text: String,
    pub kind: LineKind,
    pub mention: bool,
}

/// Three-tier Second Life identity for an avatar (LLAvatarName,
/// indra/llmessage/llavatarname.cpp): account username, legacy name and
/// chosen display name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AvatarName {
    /// Account login id ("fae.charm", "cody.woodhen", "llsay").
    pub username: String,
    /// Chosen display name ("Carter Cole"), or the legacy/account name when default.
    pub display_name: String,
    /// Legacy first name ("Fae", "Cody", "llSay").
    pub legacy_first: String,
    /// Legacy last name ("Charm", "Woodhen", "Resident").
    pub legacy_last: String,
    /// No custom display name was set (is_display_name_default).
    pub is_default: bool,
    /// Seeded from login, ObjectUpdate or UUIDNameReply before GetDisplayNames answers.
    pub temporary: bool,
}

impl AvatarName {
    /// LLAvatarName::fromString on separate first/last fields.
    pub fn from_legacy(first: &str, last: &str) -> Self {
        let (first, last) = (first.trim(), last.trim());
        let resident = last.is_empty() || last.eq_ignore_ascii_case("resident");
        let (username, display_name) = if resident {
            (first.to_lowercase(), first.to_owned())
        } else {
            (
                format!("{}.{}", first.to_lowercase(), last.to_lowercase()),
                format!("{first} {last}"),
            )
        };
        Self {
            username,
            display_name,
            legacy_first: first.to_owned(),
            legacy_last: last.to_owned(),
            is_default: true,
            temporary: true,
        }
    }

    /// LLAvatarName::fromString on a single "First Last" or "First" string.
    pub fn from_string(full_name: &str) -> Self {
        let full = full_name.trim();
        match full.split_once(' ') {
            Some((first, last)) => Self::from_legacy(first, last),
            None => Self::from_legacy(full, ""),
        }
    }

    /// LLAvatarName::fromLLSD via AvatarNameData, preserving legacy fields if
    /// the People API reply omitted them.
    pub fn from_data(d: &AvatarNameData, prev: Option<&Self>) -> Self {
        let legacy_first = if !d.legacy_first.is_empty() {
            d.legacy_first.trim().to_owned()
        } else {
            prev.map(|p| p.legacy_first.clone()).unwrap_or_default()
        };
        let legacy_last = if !d.legacy_first.is_empty() || !d.legacy_last.is_empty() {
            d.legacy_last.trim().to_owned()
        } else {
            prev.map(|p| p.legacy_last.clone()).unwrap_or_default()
        };
        let username = if !d.username.is_empty() {
            d.username.trim().to_owned()
        } else {
            prev.map(|p| p.username.clone()).unwrap_or_default()
        };
        let is_default = d.is_default || d.display_name.trim().is_empty();
        let display_name = if d.display_name.trim().is_empty() {
            username.clone()
        } else {
            d.display_name.trim().to_owned()
        };
        Self {
            username,
            display_name,
            legacy_first,
            legacy_last,
            is_default,
            temporary: false,
        }
    }

    /// LLAvatarName::getUserNameForDisplay with "Resident" trimmed:
    /// "Fae Charm", "Cody Woodhen", "llSay", "cedanyrose".
    pub fn user_name(&self) -> String {
        let (f, l) = (&self.legacy_first, &self.legacy_last);
        if !f.is_empty() {
            if l.is_empty() || l.eq_ignore_ascii_case("resident") {
                f.clone()
            } else {
                format!("{f} {l}")
            }
        } else if !self.username.is_empty() {
            self.username.clone()
        } else {
            self.display_name.clone()
        }
    }

    /// LLAvatarName::getDisplayName: prefers legacy capitalization when the
    /// display name is defaulted.
    pub fn display_label(&self) -> String {
        if self.is_default && !self.legacy_first.is_empty() {
            self.user_name()
        } else if !self.display_name.is_empty() {
            self.display_name.clone()
        } else {
            self.user_name()
        }
    }

    /// True when the display name adds distinct information beyond the
    /// account's legacy name / username (omits redundant "Kit Ristow (kit.ristow)").
    pub fn has_distinct_display(&self) -> bool {
        !self.is_default
            && !self.username.is_empty()
            && !same_identity_name(&self.display_name, &self.username)
            && !same_identity_name(&self.display_name, &self.user_name())
    }

    /// LLAvatarName::getCompleteName with redundant "(username)" omitted:
    /// "Carter Cole (cody.woodhen)", "Kit Ristow", "Vladimir".
    pub fn complete_name(&self) -> String {
        let main = self.display_label();
        if self.has_distinct_display() {
            format!("{main} ({})", self.username)
        } else {
            main
        }
    }

    /// Account line for Inspect: "Fae Charm (fae.charm)" or "cedanyrose".
    pub fn account_line(&self) -> String {
        let legacy = self.user_name();
        if self.username.is_empty() || legacy == self.username {
            legacy
        } else {
            format!("{legacy} ({})", self.username)
        }
    }

    /// Formats the name for a list of people (Radar, Friends, Go, chat rail).
    pub fn format_list(&self, fmt: ListNameFormat) -> String {
        match fmt {
            ListNameFormat::Legacy => self.user_name(),
            ListNameFormat::Username => {
                if self.username.is_empty() {
                    self.user_name()
                } else {
                    self.username.clone()
                }
            }
            ListNameFormat::Display => self.display_label(),
            ListNameFormat::Complete => self.complete_name(),
        }
    }

    /// Distinct search / completion strings for this resident.
    pub fn search_terms(&self) -> Vec<String> {
        let mut out = Vec::new();
        for s in [self.user_name(), self.username.clone(), self.display_label()] {
            if !s.is_empty() && !out.iter().any(|x: &String| x.eq_ignore_ascii_case(&s)) {
                out.push(s);
            }
        }
        out
    }
}

fn strip_resident(s: &str) -> &str {
    let s = s.trim();
    let idx = s.len().saturating_sub(9);
    if s.len() > 9 && s.is_char_boundary(idx) && s[idx..].eq_ignore_ascii_case(" resident") {
        s[..idx].trim_end()
    } else {
        s
    }
}

/// True when `a` and `b` name the same Second Life account ("Kit Ristow" and
/// "kit.ristow", or "llSay" and "llSay Resident").
pub fn same_identity_name(a: &str, b: &str) -> bool {
    let norm = |s: &str| -> String {
        strip_resident(s)
            .chars()
            .map(|c| if c == '.' { ' ' } else { c })
            .flat_map(char::to_lowercase)
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let na = norm(a);
    !na.is_empty() && na == norm(b)
}

/// Collapses "Kit Ristow (kit.ristow)" -> "Kit Ristow" on object-relayed RP
/// lines while keeping distinct pairs like "Ney Korvin (fae.charm)" intact.
pub fn dedup_object_sender(from_name: &str) -> String {
    let trimmed = from_name.trim_end();
    if let Some(without_close) = trimmed.strip_suffix(')')
        && let Some((prefix, suffix)) = without_close.rsplit_once(" (")
        && same_identity_name(prefix, suffix)
    {
        return prefix.to_owned();
    }
    from_name.to_owned()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BufferKind {
    Local,
    System,
    /// A one-to-one IM: the other agent.
    Im(Uuid),
    /// A group (session id = group id) or conference session.
    Session(Uuid),
}

#[derive(Debug)]
pub struct Buffer {
    pub kind: BufferKind,
    pub title: String,
    pub lines: VecDeque<Line>,
    pub unread: bool,
    pub mention: bool,
    /// The IM session id the other side uses (one-to-one IMs).
    pub session: Uuid,
    pub typing: bool,
}

impl Buffer {
    pub fn push(&mut self, line: Line, focused: bool) {
        if !focused {
            self.unread = true;
            self.mention |= line.mention;
        }
        if self.lines.len() == MAX_LINES {
            self.lines.pop_front();
        }
        self.lines.push_back(line);
    }
}

/// HH:MM in SLT (America/Los_Angeles), independent of the host's zone.
pub fn clock() -> String {
    clock_at(std::time::SystemTime::now().into())
}

fn clock_at(time: chrono::DateTime<chrono::Utc>) -> String {
    time.with_timezone(&chrono_tz::America::Los_Angeles).format("%H:%M").to_string()
}

/// The fields of an ObjectUpdate the sidekick keeps.
#[derive(Debug, Clone, Default)]
pub struct Seen {
    pub local_id: u32,
    pub full_id: Uuid,
    pub parent_id: u32,
    pub avatar: bool,
    pub click_action: u8,
    pub position: Vec3,
    pub rotation: Quat,
    pub owner_id: Uuid,
    pub text: String,
    pub attach_item: Option<Uuid>,
    pub name: Option<String>,
}

impl From<&ObjectUpdate> for Seen {
    fn from(u: &ObjectUpdate) -> Seen {
        let avatar = u.is_avatar();
        let attach_item = (u.parent_id != 0 && u.attachment_point() != 0)
            .then(|| u.name_value("AttachItemID").and_then(|s| Uuid::parse_str(&s).ok()))
            .flatten();
        let name = avatar
            .then(|| {
                let first = u.name_value("FirstName")?;
                let last = u.name_value("LastName").unwrap_or_default();
                Some(if last.is_empty() || last.eq_ignore_ascii_case("resident") {
                    first
                } else {
                    format!("{first} {last}")
                })
            })
            .flatten();
        Seen {
            local_id: u.local_id,
            full_id: u.full_id,
            parent_id: u.parent_id,
            avatar,
            click_action: u.click_action,
            position: u.position,
            rotation: u.rotation,
            owner_id: u.owner_id,
            text: u.text.trim().to_owned(),
            attach_item,
            name,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Obj {
    pub full_id: Uuid,
    pub parent: u32,
    pub pcode_avatar: bool,
    pub position: Vec3,
    pub rotation: Quat,
    pub owner: Uuid,
    pub text: String,
    pub click_sit: bool,
    pub attach_item: Option<Uuid>,
    pub name: Option<String>,
}

/// One radar row (FSRadarEntry).
#[derive(Debug, Clone)]
pub struct Nearby {
    pub id: Uuid,
    pub name: String,
    pub username: String,
    pub distance: f64,
    pub dz: f64,
    /// From us to them (global metres; x east, y north).
    pub offset: DVec3,
    pub typing: bool,
    pub sitting: bool,
    /// Only a coarse location (outside the interest list).
    pub coarse: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Band {
    Whisper,
    Say,
    Shout,
    Region,
}

impl Band {
    pub fn of(distance: f64) -> Band {
        if distance <= 10.0 {
            Band::Whisper
        } else if distance <= 20.0 {
            Band::Say
        } else if distance <= 100.0 {
            Band::Shout
        } else {
            Band::Region
        }
    }
}

#[derive(Default)]
pub struct World {
    pub agent: Uuid,
    pub region: RegionHandle,
    pub region_name: String,
    regions: HashMap<RegionHandle, String>,
    /// Region-local position of the agent in `region`.
    pub position: Vec3,
    pub buffers: Vec<Buffer>,
    objects: HashMap<(RegionHandle, u32), Obj>,
    /// Just identity/parent metadata for prims, including culled seat children.
    prim_links: HashMap<(RegionHandle, u32), (Uuid, u32)>,
    animation_sources: HashMap<Uuid, HashSet<Uuid>>,
    animation_stops: Vec<Uuid>,
    by_id: HashMap<Uuid, (RegionHandle, u32)>,
    coarse: HashMap<Uuid, (RegionHandle, Vec3)>,
    pub typing: HashSet<Uuid>,
    pub list_format: ListNameFormat,
    /// Whether the current region has granted the `GetDisplayNames` capability.
    pub display_names_cap: bool,
    /// id → three-tier avatar name.
    pub names: HashMap<Uuid, AvatarName>,
    legacy_asked: HashSet<Uuid>,
    legacy_to_ask: Vec<Uuid>,
    display_asked: HashSet<Uuid>,
    display_to_ask: Vec<Uuid>,
    /// Object names and sit texts (ObjectPropertiesFamily), by object id.
    props: HashMap<Uuid, Props>,
    props_asked: HashSet<Uuid>,
}

#[derive(Debug, Clone, Default)]
pub struct Props {
    pub name: String,
    pub sit_name: String,
}

/// A place to sit, described for someone who cannot see it.
#[derive(Debug, Clone, PartialEq)]
pub struct SitTarget {
    pub id: Uuid,
    pub label: String,
    /// Whether the object's name is known yet.
    pub named: bool,
    pub distance: f32,
    /// From us to it (x east, y north, z up).
    pub offset: Vec3,
}

impl World {
    pub fn new(agent: Uuid) -> World {
        let mut w = World {
            agent,
            ..Default::default()
        };
        w.buffers.push(Buffer::new(BufferKind::Local, aurora_i18n::tr!("tui-buffer-local")));
        w.buffers
            .push(Buffer::new(BufferKind::System, aurora_i18n::tr!("tui-buffer-system")));
        w
    }

    pub fn buffer(&mut self, kind: BufferKind, title: impl FnOnce() -> String) -> usize {
        if let Some(i) = self.buffers.iter().position(|b| b.kind == kind) {
            return i;
        }
        self.buffers.push(Buffer::new(kind, &title()));
        self.buffers.len() - 1
    }

    pub fn find(&self, kind: BufferKind) -> Option<usize> {
        self.buffers.iter().position(|b| b.kind == kind)
    }

    pub fn system(&mut self, text: impl Into<String>, focused: usize) {
        let i = self.find(BufferKind::System).unwrap_or(0);
        self.buffers[i].push(
            Line {
                time: clock(),
                who: String::new(),
                speaker: None,
                text: text.into(),
                kind: LineKind::System,
                mention: false,
            },
            i == focused,
        );
    }

    pub fn set_region_name(&mut self, handle: RegionHandle, name: &str) {
        self.regions.insert(handle, name.to_owned());
        if handle == self.region {
            self.region_name = name.to_owned();
        }
    }

    pub fn main_region(&mut self, handle: RegionHandle) {
        if self.region != handle {
            self.release_seat();
            self.display_names_cap = false;
        }
        self.region = handle;
        self.region_name = self.regions.get(&handle).cloned().unwrap_or_default();
        // Only the agent's region is kept (neighbours are refused anyway).
        self.objects.retain(|(h, _), _| *h == handle);
        self.prim_links.retain(|(h, _), _| *h == handle);
        self.by_id.retain(|_, (h, _)| *h == handle);
        self.coarse.retain(|_, (h, _)| *h == handle);
        let ids: HashSet<Uuid> = self.by_id.keys().copied().collect();
        self.props.retain(|id, _| ids.contains(id));
        self.props_asked.retain(|id| ids.contains(id));
    }

    fn global(handle: RegionHandle, local: Vec3) -> DVec3 {
        let (x, y) = handle_to_origin(handle);
        DVec3::new(x as f64, y as f64, 0.0) + local.as_dvec3()
    }

    pub fn agent_global(&self) -> DVec3 {
        Self::global(self.region, self.self_position())
    }

    /// The agent's region-local position, following a seat.
    pub fn self_position(&self) -> Vec3 {
        self.by_id
            .get(&self.agent)
            .and_then(|k| self.objects.get(k).map(|o| (k.0, o)))
            .map_or(self.position, |(h, o)| self.absolute(h, o))
    }

    fn absolute(&self, handle: RegionHandle, o: &Obj) -> Vec3 {
        self.placement(handle, o).0
    }

    /// Region position and rotation: a child's are in its parent's frame
    /// (LLViewerObject::getPositionRegion / getRotationRegion).
    fn placement(&self, handle: RegionHandle, o: &Obj) -> (Vec3, Quat) {
        let mut pos = o.position;
        let mut rot = o.rotation;
        let mut parent = o.parent;
        // Seats and attachments nest a few levels at most.
        for _ in 0..4 {
            if parent == 0 {
                break;
            }
            match self.objects.get(&(handle, parent)) {
                Some(p) => {
                    pos = p.position + p.rotation * pos;
                    rot = p.rotation * rot;
                    parent = p.parent;
                }
                None => break,
            }
        }
        (pos, rot)
    }

    pub fn object_updates(&mut self, handle: RegionHandle, objects: &[ObjectUpdate]) {
        let seen: Vec<Seen> = objects.iter().map(Seen::from).collect();
        self.seen(handle, &seen);
    }

    /// Avatars seen for the first time are queued for a name request.
    pub fn seen(&mut self, handle: RegionHandle, objects: &[Seen]) {
        if handle != self.region && self.region != 0 {
            return;
        }
        for u in objects {
            let avatar = u.avatar;
            if u.full_id == self.agent
                && let Some(key) = self.by_id.get(&self.agent)
                && self.objects.get(key).is_some_and(|o| o.parent != u.parent_id)
            {
                self.release_seat();
            }
            if avatar {
                self.prim_links.remove(&(handle, u.local_id));
            } else {
                self.prim_links.insert((handle, u.local_id), (u.full_id, u.parent_id));
            }
            let attach_item = u.attach_item;
            let name = u.name.clone();
            // Plain prims far from anything a text client uses are dropped:
            // only roots, avatars, attachments and texted or sit-click prims.
            let keep = avatar
                || u.parent_id == 0
                || attach_item.is_some()
                || !u.text.is_empty()
                || u.click_action == CLICK_ACTION_SIT
                || self
                    .objects
                    .get(&(handle, u.parent_id))
                    .is_some_and(|p| p.pcode_avatar || p.attach_item.is_some());
            if !keep {
                continue;
            }
            if avatar {
                if let Some(ref full) = name {
                    self.note_sender_name(u.full_id, full);
                } else {
                    self.ask_name(u.full_id);
                }
            }
            if let Some(old) = self.objects.get(&(handle, u.local_id))
                && old.full_id != u.full_id
            {
                self.by_id.remove(&old.full_id);
            }
            self.by_id.insert(u.full_id, (handle, u.local_id));
            self.objects.insert(
                (handle, u.local_id),
                Obj {
                    full_id: u.full_id,
                    parent: u.parent_id,
                    pcode_avatar: avatar,
                    position: u.position,
                    rotation: u.rotation,
                    owner: u.owner_id,
                    text: u.text.clone(),
                    click_sit: u.click_action == CLICK_ACTION_SIT,
                    attach_item,
                    name,
                },
            );
        }
    }

    pub fn terse(&mut self, handle: RegionHandle, local: u32, position: Vec3, rotation: Quat) {
        if let Some(o) = self.objects.get_mut(&(handle, local)) {
            o.position = position;
            o.rotation = rotation;
        }
    }

    /// Returns the ids of the objects removed.
    pub fn killed(&mut self, handle: RegionHandle, locals: &[u32]) -> Vec<Uuid> {
        if self.by_id.get(&self.agent).is_some_and(|key| {
            key.0 == handle
                && self
                    .objects
                    .get(key)
                    .is_some_and(|o| o.parent != 0 && (locals.contains(&o.parent) || locals.contains(&self.prim_root(handle, o.parent))))
        }) {
            self.release_seat();
        }
        let mut gone = Vec::new();
        for l in locals {
            if let Some((id, _)) = self.prim_links.remove(&(handle, *l)) {
                self.stop_source(id);
            }
            if let Some(o) = self.objects.remove(&(handle, *l)) {
                self.by_id.remove(&o.full_id);
                self.props.remove(&o.full_id);
                self.props_asked.remove(&o.full_id);
                gone.push(o.full_id);
            }
        }
        gone
    }

    /// process_avatar_animation: source blocks align by index; omitted
    /// sources retain their previous association while the motion is active.
    pub fn own_animations(&mut self, anims: &[(Uuid, i32)], sources: &[Uuid]) {
        self.animation_sources.retain(|_, motions| {
            motions.retain(|id| anims.iter().any(|(active, _)| active == id));
            !motions.is_empty()
        });
        for ((id, _), source) in anims.iter().zip(sources) {
            if !source.is_nil() {
                self.animation_sources.entry(*source).or_default().insert(*id);
            }
        }
    }

    fn prim_root(&self, handle: RegionHandle, mut local: u32) -> u32 {
        for _ in 0..64 {
            let Some((_, parent)) = self.prim_links.get(&(handle, local)) else {
                break;
            };
            if *parent == 0 || !self.prim_links.contains_key(&(handle, *parent)) {
                break;
            }
            local = *parent;
        }
        local
    }

    /// LLVOAvatar::getOffObject / LLVOAvatarSelf::stopMotionFromSource:
    /// stop only the old seat's linkset, never our AO or worn attachments.
    fn release_seat(&mut self) {
        let Some((handle, parent)) = self
            .by_id
            .get(&self.agent)
            .and_then(|key| self.objects.get(key).map(|o| (key.0, o.parent)))
            .filter(|(_, parent)| *parent != 0)
        else {
            return;
        };
        let root = self.prim_root(handle, parent);
        let sources: Vec<_> = self
            .prim_links
            .iter()
            .filter(|((h, local), _)| *h == handle && self.prim_root(handle, *local) == root)
            .map(|(_, (id, _))| *id)
            .collect();
        for source in sources {
            self.stop_source(source);
        }
    }

    fn stop_source(&mut self, source: Uuid) {
        if let Some(motions) = self.animation_sources.remove(&source) {
            for id in motions {
                if !self.animation_stops.contains(&id) {
                    log::info!("animation source released: stop {id} from {source}");
                    self.animation_stops.push(id);
                }
            }
        }
    }

    pub fn take_animation_stops(&mut self) -> Vec<(Uuid, bool)> {
        std::mem::take(&mut self.animation_stops)
            .into_iter()
            .map(|id| (id, false))
            .collect()
    }

    pub fn coarse(&mut self, handle: RegionHandle, positions: &[(Uuid, Vec3)]) {
        if handle != self.region {
            return;
        }
        self.coarse.retain(|_, (h, _)| *h != handle);
        for (id, pos) in positions {
            self.coarse.insert(*id, (handle, *pos));
            self.ask_name(*id);
        }
    }

    pub fn set_typing(&mut self, avatar: Uuid, typing: bool) {
        if typing {
            self.typing.insert(avatar);
        } else {
            self.typing.remove(&avatar);
        }
    }

    pub fn typing_nearby(&self) -> Vec<String> {
        self.typing
            .iter()
            .filter(|id| **id != self.agent)
            .map(|id| self.list_name(*id))
            .collect()
    }

    pub fn take_legacy_name_requests(&mut self) -> Vec<Uuid> {
        std::mem::take(&mut self.legacy_to_ask)
    }

    /// Drains pending `GetDisplayNames` requests once the region has granted
    /// the capability; holds them while seed capabilities are still arriving.
    pub fn take_display_name_requests(&mut self) -> Vec<Uuid> {
        if !self.display_names_cap {
            return Vec::new();
        }
        std::mem::take(&mut self.display_to_ask)
    }

    pub fn ask_legacy_only(&mut self, id: Uuid) {
        if !id.is_nil() && !self.names.contains_key(&id) && self.legacy_asked.insert(id) {
            self.legacy_to_ask.push(id);
        }
    }

    pub fn ask_name(&mut self, id: Uuid) {
        if id.is_nil() {
            return;
        }
        self.ask_legacy_only(id);
        if self.names.get(&id).is_none_or(|n| n.temporary) && self.display_asked.insert(id) {
            self.display_to_ask.push(id);
        }
    }

    /// Re-queues ids when `RequestDisplayNames` raced a region change before
    /// capabilities were ready, and ensures legacy names are fetched.
    pub fn on_display_names_failed(&mut self, ids: &[Uuid]) {
        for &id in ids {
            self.ask_legacy_only(id);
            if !self.display_names_cap && self.display_asked.remove(&id) {
                self.ask_name(id);
            }
        }
    }

    /// Seeds a temporary legacy name from a packet's `from_name` / `ObjectUpdate`
    /// and queues `GetDisplayNames` if we do not yet have a People API record.
    pub fn note_sender_name(&mut self, id: Uuid, from_name: &str) {
        if id.is_nil() {
            return;
        }
        let trimmed = from_name.trim();
        if !trimmed.is_empty() && !self.names.contains_key(&id) {
            self.legacy_asked.insert(id);
            self.apply_name(id, AvatarName::from_string(trimmed), true);
        }
        self.ask_name(id);
    }

    pub fn set_legacy_name(&mut self, id: Uuid, first: &str, last: &str) {
        if id.is_nil() || self.names.get(&id).is_some_and(|n| !n.temporary) {
            return;
        }
        self.legacy_asked.insert(id);
        self.apply_name(id, AvatarName::from_legacy(first, last), true);
    }

    pub fn set_display_name(&mut self, data: &AvatarNameData) {
        if data.id.is_nil() {
            return;
        }
        self.legacy_asked.insert(data.id);
        self.display_asked.insert(data.id);
        let upgrade_lines = self.names.get(&data.id).is_none_or(|n| n.temporary);
        let next = AvatarName::from_data(data, self.names.get(&data.id));
        self.apply_name(data.id, next, upgrade_lines);
    }

    fn apply_name(&mut self, id: Uuid, name: AvatarName, upgrade_lines: bool) {
        self.names.insert(id, name);
        let title = self.list_name(id);
        let complete = self.chat_name(id);
        for b in &mut self.buffers {
            if b.kind == BufferKind::Im(id) {
                b.title.clone_from(&title);
            }
            if upgrade_lines {
                for line in &mut b.lines {
                    if let Some((speaker, fmt)) = line.speaker
                        && speaker == id
                    {
                        line.who = fmt.apply(complete.clone());
                    }
                }
            }
        }
    }

    /// Compact, uniform name for lists (Radar, Friends, Go, left chat rail).
    pub fn list_name(&self, id: Uuid) -> String {
        if let Some(n) = self.names.get(&id) {
            return n.format_list(self.list_format);
        }
        self.fallback_name(id)
    }

    /// Complete name (`Display Name (username)` with smart deduplication) for
    /// chat messages, IM headers and the status bar.
    pub fn chat_name(&self, id: Uuid) -> String {
        if let Some(n) = self.names.get(&id) {
            return n.complete_name();
        }
        self.fallback_name(id)
    }

    /// Complete name when cached, else a trimmed fallback from the packet.
    pub fn chat_name_or(&self, id: Uuid, fallback: &str) -> String {
        if let Some(n) = self.names.get(&id) {
            return n.complete_name();
        }
        let trimmed = strip_resident(fallback);
        if !trimmed.is_empty() {
            trimmed.to_owned()
        } else {
            self.fallback_name(id)
        }
    }

    fn fallback_name(&self, id: Uuid) -> String {
        self.by_id
            .get(&id)
            .and_then(|k| self.objects.get(k))
            .and_then(|o| o.name.clone())
            .unwrap_or_else(|| "…".into())
    }

    /// The object the agent sits on.
    pub fn sitting_on(&self) -> Option<Uuid> {
        let (h, l) = *self.by_id.get(&self.agent)?;
        let seat = self.objects.get(&(h, l))?.parent;
        (seat != 0).then(|| self.objects.get(&(h, seat)).map(|o| o.full_id)).flatten()
    }

    pub fn on_object(&self) -> bool {
        self.by_id
            .get(&self.agent)
            .and_then(|key| self.objects.get(key))
            .is_some_and(|o| o.parent != 0)
    }

    /// The item ids of our worn attachments (their AttachItemID).
    pub fn worn_items(&self) -> HashSet<Uuid> {
        let Some(&(h, me)) = self.by_id.get(&self.agent) else {
            return HashSet::new();
        };
        self.objects
            .iter()
            .filter(|((rh, _), o)| *rh == h && o.parent == me)
            .filter_map(|(_, o)| o.attach_item)
            .collect()
    }

    pub fn is_ours(&self, object: Uuid) -> bool {
        self.by_id
            .get(&object)
            .and_then(|k| self.objects.get(k))
            .is_some_and(|o| o.owner == self.agent)
    }

    /// The radar, nearest first (FSRadar::updateRadarList).
    pub fn radar(&self) -> Vec<Nearby> {
        let me = self.agent_global();
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for (&(h, _), o) in &self.objects {
            if !o.pcode_avatar || o.full_id == self.agent {
                continue;
            }
            seen.insert(o.full_id);
            let pos = Self::global(h, self.absolute(h, o));
            out.push(self.entry(o.full_id, pos, me, o.parent != 0, false));
        }
        for (id, (h, pos)) in &self.coarse {
            if *id == self.agent || seen.contains(id) {
                continue;
            }
            // CoarseLocationUpdate's z is unknown (0) for flyers above 1020 m.
            out.push(self.entry(*id, Self::global(*h, *pos), me, false, true));
        }
        out.sort_by(|a, b| a.distance.total_cmp(&b.distance));
        out
    }

    fn entry(&self, id: Uuid, pos: DVec3, me: DVec3, sitting: bool, coarse: bool) -> Nearby {
        let name = self.list_name(id);
        let username = self.names.get(&id).map(|n| n.username.clone()).unwrap_or_default();
        Nearby {
            id,
            name,
            username,
            distance: pos.distance(me),
            dz: pos.z - me.z,
            offset: pos - me,
            typing: self.typing.contains(&id),
            sitting,
            coarse,
        }
    }

    /// The floating texts (llSetText) of an avatar's attachments and their
    /// prims: titlers, RP meters. Empty lines are dropped.
    pub fn titler(&self, avatar: Uuid) -> Vec<String> {
        let Some(&(h, me)) = self.by_id.get(&avatar) else {
            return Vec::new();
        };
        let roots: HashSet<u32> = self
            .objects
            .iter()
            .filter(|((rh, _), o)| *rh == h && o.parent == me)
            .map(|((_, l), _)| *l)
            .collect();
        let mut texts: Vec<(u32, &str)> = self
            .objects
            .iter()
            .filter(|((rh, l), o)| *rh == h && !o.text.is_empty() && (roots.contains(l) || roots.contains(&o.parent)))
            .map(|((_, l), o)| (*l, o.text.as_str()))
            .collect();
        texts.sort_by_key(|(l, _)| *l);
        texts.into_iter().map(|(_, t)| t.to_owned()).collect()
    }

    /// The linkset root of an object (itself when it is one).
    fn root(&self, handle: RegionHandle, local: u32) -> u32 {
        let mut l = local;
        for _ in 0..4 {
            match self.objects.get(&(handle, l)) {
                Some(o) if o.parent != 0 && self.objects.get(&(handle, o.parent)).is_some_and(|p| !p.pcode_avatar) => {
                    l = o.parent;
                }
                _ => break,
            }
        }
        l
    }

    /// Objects one can sit on nearby: prims with a sit click action, texted
    /// roots, and our own roots, within `range`; never an attachment, an
    /// avatar or a prim of one. (key, object, distance, offset from us).
    fn sit_candidates(&self, range: f32) -> Vec<(u32, &Obj, f32, Vec3)> {
        let me = self.self_position();
        self.objects
            .iter()
            .filter(|((h, _), o)| *h == self.region && !o.pcode_avatar && o.attach_item.is_none())
            .filter(|(_, o)| o.click_sit || (o.parent == 0 && (!o.text.is_empty() || o.owner == self.agent)))
            .filter(|((h, _), o)| {
                self.objects
                    .get(&(*h, o.parent))
                    .is_none_or(|p| !p.pcode_avatar && p.attach_item.is_none())
            })
            .map(|((h, l), o)| {
                let offset = self.absolute(*h, o) - me;
                (*l, o, offset.length(), offset)
            })
            .filter(|(_, _, d, _)| *d <= range)
            .collect()
    }

    /// Sit targets whose names are still unknown, and their roots, at most
    /// `max`; each object is asked once.
    pub fn take_property_requests(&mut self, range: f32, max: usize) -> Vec<Uuid> {
        let mut want = Vec::new();
        let mut candidates = self.sit_candidates(range);
        candidates.sort_by(|a, b| a.2.total_cmp(&b.2));
        for (l, o, _, _) in candidates {
            let root = self.root(self.region, l);
            let root_id = self.objects.get(&(self.region, root)).map_or(o.full_id, |r| r.full_id);
            for id in [root_id, o.full_id] {
                if !self.props.contains_key(&id) && !self.props_asked.contains(&id) && !want.contains(&id) {
                    want.push(id);
                }
            }
            if want.len() >= max {
                break;
            }
        }
        want.truncate(max);
        self.props_asked.extend(want.iter().copied());
        want
    }

    /// ObjectPropertiesFamily answers.
    pub fn set_props(&mut self, props: &[aurora_net::build::ObjectProps]) {
        for p in props {
            if self.by_id.contains_key(&p.object_id) {
                self.props.insert(
                    p.object_id,
                    Props {
                        name: p.name.trim().to_owned(),
                        sit_name: p.sit_name.trim().to_owned(),
                    },
                );
            }
        }
    }

    /// Places to sit nearby, nearest first, each named after its object.
    pub fn sit_targets(&self, range: f32) -> Vec<SitTarget> {
        let mut out: Vec<SitTarget> = self
            .sit_candidates(range)
            .into_iter()
            .map(|(l, o, distance, offset)| {
                let root = self.root(self.region, l);
                let root_obj = self.objects.get(&(self.region, root)).unwrap_or(o);
                let root_props = self.props.get(&root_obj.full_id);
                let prim_props = (root != l).then(|| self.props.get(&o.full_id)).flatten();
                let hover = if o.text.is_empty() { &root_obj.text } else { &o.text };
                let sit_name = prim_props
                    .map(|p| p.sit_name.as_str())
                    .filter(|t| !t.is_empty())
                    .or(root_props.map(|p| p.sit_name.as_str()))
                    .unwrap_or("");
                SitTarget {
                    id: o.full_id,
                    label: sit_label(
                        root_props.map(|p| p.name.as_str()),
                        prim_props.map(|p| p.name.as_str()),
                        sit_name,
                        hover,
                    ),
                    named: root_props.is_some(),
                    distance,
                    offset,
                }
            })
            .collect();
        out.sort_by(|a, b| a.distance.total_cmp(&b.distance));
        out.truncate(20);
        out
    }

    /// Where to teleport to stand in front of an avatar and face them:
    /// (region position, look-at direction). None when their height is
    /// unknown (FSRadar::teleportToAvatar, AVATAR_UNKNOWN_Z_OFFSET).
    pub fn in_front_of(&self, id: Uuid) -> Option<(Vec3, Vec3)> {
        let me = self.self_position();
        if let Some(&(h, l)) = self.by_id.get(&id)
            && h == self.region
            && let Some(o) = self.objects.get(&(h, l))
        {
            let (pos, rot) = self.placement(h, o);
            return Some(in_front(pos, Some(rot), me));
        }
        let (h, pos) = self.coarse.get(&id)?;
        (*h == self.region && pos.z < COARSE_UNKNOWN_Z).then(|| in_front(*pos, None, me))
    }

    pub fn object_count(&self) -> usize {
        self.objects.len()
    }
}

impl Buffer {
    fn new(kind: BufferKind, title: &str) -> Buffer {
        Buffer {
            kind,
            title: title.to_owned(),
            lines: VecDeque::new(),
            unread: false,
            mention: false,
            session: Uuid::nil(),
            typing: false,
        }
    }
}

/// Whether `text` names the agent: any word of its display name or
/// username (Firestorm's FSKeywords "own name" match), case-insensitive.
pub fn mentions(text: &str, names: &[String]) -> bool {
    let lower = text.to_lowercase();
    names.iter().filter(|n| n.chars().count() >= 3).any(|n| {
        let n = n.to_lowercase();
        lower.match_indices(&n).any(|(at, _)| {
            let before = lower[..at].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
            let after = lower[at + n.len()..].chars().next().is_none_or(|c| !c.is_alphanumeric());
            before && after
        })
    })
}

/// Whether an object name says something (the defaults do not).
fn meaningful(name: &str) -> bool {
    !name.is_empty() && !name.eq_ignore_ascii_case("object") && !name.eq_ignore_ascii_case("primitive")
}

/// What a sit target is called: the linkset's name, then the seat prim's
/// own name, its sit text and the first line of its hover text. Until the
/// linkset's name arrives the label says so, so that a seat is never
/// mistaken for a named one.
pub fn sit_label(root_name: Option<&str>, prim_name: Option<&str>, sit_name: &str, hover: &str) -> String {
    let root = root_name.filter(|n| meaningful(n));
    let prim = prim_name.filter(|n| meaningful(n) && Some(*n) != root);
    let name = match (root_name, root, prim) {
        (None, _, Some(p)) => format!("{p}, {}", aurora_i18n::text("tui-object-name-pending")),
        (None, _, None) => aurora_i18n::text("tui-object-name-pending").to_owned(),
        (_, Some(r), Some(p)) => format!("{r}: {p}"),
        (_, Some(n), None) | (_, None, Some(n)) => n.to_owned(),
        (_, None, None) => aurora_i18n::text("tui-object-unnamed").to_owned(),
    };
    let mut parts = vec![name];
    if !sit_name.is_empty() {
        parts.push(tr!("tui-sit-text", text = sit_name));
    }
    if let Some(line) = hover.lines().map(str::trim).find(|l| !l.is_empty()) {
        parts.push(tr!("tui-sit-hover", text = line));
    }
    parts.join(", ")
}

/// Where to stand in front of someone at `target`, facing them: a step
/// along their facing, or from our side when it is unknown.
pub fn in_front(target: Vec3, facing: Option<Quat>, me: Vec3) -> (Vec3, Vec3) {
    let flat = |v: Vec3| Vec3::new(v.x, v.y, 0.0).normalize_or_zero();
    let mut forward = facing.map_or(Vec3::ZERO, |r| flat(r * Vec3::X));
    if forward == Vec3::ZERO {
        forward = flat(me - target);
    }
    if forward == Vec3::ZERO {
        forward = Vec3::X;
    }
    let dest = target + forward * IN_FRONT_DISTANCE + Vec3::Z * IN_FRONT_HEIGHT;
    (dest, -forward)
}

/// One of eight compass points (x east, y north).
pub fn compass(dx: f32, dy: f32) -> &'static str {
    const POINTS: [&str; 8] = [
        "tui-dir-e",
        "tui-dir-ne",
        "tui-dir-n",
        "tui-dir-nw",
        "tui-dir-w",
        "tui-dir-sw",
        "tui-dir-s",
        "tui-dir-se",
    ];
    let turn = dy.atan2(dx).to_degrees().rem_euclid(360.0);
    POINTS[((turn + 22.5) / 45.0) as usize % 8]
}

/// "12 m north-east, 3 m up": how far and which way, in words.
pub fn describe(offset: Vec3) -> String {
    let flat = Vec3::new(offset.x, offset.y, 0.0).length();
    let mut out = if flat < 1.0 {
        tr!("tui-place-here").to_owned()
    } else {
        tr!(
            "tui-place",
            distance = flat.round() as i64,
            direction = aurora_i18n::text(compass(offset.x, offset.y))
        )
    };
    let dz = offset.z.round() as i64;
    if dz >= 2 {
        out = format!("{out}, {}", tr!("tui-above", height = dz));
    } else if dz <= -2 {
        out = format!("{out}, {}", tr!("tui-below", height = -dz));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tui_clock_uses_slt_across_daylight_saving_transitions() {
        for (utc, expected) in [
            ("2026-01-02T03:04:00Z", "19:04"),
            ("2026-07-02T03:04:00Z", "20:04"),
            ("2026-03-08T09:59:59Z", "01:59"),
            ("2026-03-08T10:00:00Z", "03:00"),
            ("2026-11-01T08:59:59Z", "01:59"),
            ("2026-11-01T09:00:00Z", "01:00"),
        ] {
            let time = chrono::DateTime::parse_from_rfc3339(utc).expect("test timestamp");
            assert_eq!(clock_at(time.to_utc()), expected, "{utc}");
        }
    }

    fn seen(local: u32, id: u128, parent: u32, avatar: bool, pos: Vec3, text: &str, name: Option<&str>) -> Seen {
        Seen {
            local_id: local,
            full_id: Uuid::from_u128(id),
            parent_id: parent,
            avatar,
            position: pos,
            text: text.into(),
            name: name.map(str::to_owned),
            ..Default::default()
        }
    }

    #[test]
    fn tui_leaving_seat_stops_its_linkset_but_not_ao_or_attachments() {
        let mut w = World::new(Uuid::from_u128(1));
        w.main_region(1);
        w.seen(
            1,
            &[
                seen(10, 1, 21, true, Vec3::ZERO, "", None),
                seen(20, 2, 0, false, Vec3::ZERO, "", None),
                seen(21, 3, 20, false, Vec3::ZERO, "", None),
                seen(22, 4, 20, false, Vec3::ZERO, "", None),
                seen(30, 5, 10, false, Vec3::ZERO, "", None),
                seen(40, 6, 0, false, Vec3::ZERO, "", None),
            ],
        );
        assert!(!w.by_id.contains_key(&Uuid::from_u128(4)), "plain seat children stay culled");
        let anims: Vec<_> = (100..106).map(|id| (Uuid::from_u128(id), 1)).collect();
        let sources: Vec<_> = (1..=6).map(Uuid::from_u128).collect();
        w.own_animations(&anims, &sources);
        // Source-less updates preserve known sources only while still playing.
        w.own_animations(&anims[1..], &[]);
        assert!(!w.animation_sources.contains_key(&Uuid::from_u128(1)));
        w.own_animations(&anims, &sources);
        w.seen(1, &[seen(10, 1, 0, true, Vec3::ZERO, "", None)]);
        let mut stops = w.take_animation_stops();
        stops.sort();
        assert_eq!(stops, (101..104).map(|id| (Uuid::from_u128(id), false)).collect::<Vec<_>>());
        for source in [1, 5, 6] {
            assert!(w.animation_sources.contains_key(&Uuid::from_u128(source)));
        }
        w.seen(1, &[seen(10, 1, 0, true, Vec3::ZERO, "", None)]);
        assert!(w.take_animation_stops().is_empty());
    }

    #[test]
    fn tui_region_change_releases_seat_and_drops_old_prim_metadata() {
        let mut w = World::new(Uuid::from_u128(1));
        w.main_region(1);
        w.seen(
            1,
            &[
                seen(10, 1, 20, true, Vec3::ZERO, "", None),
                seen(20, 2, 0, false, Vec3::ZERO, "", None),
            ],
        );
        let anim = Uuid::from_u128(100);
        w.own_animations(&[(anim, 1)], &[Uuid::from_u128(2)]);
        w.main_region(2);
        assert_eq!(w.take_animation_stops(), vec![(anim, false)]);
        assert!(w.prim_links.is_empty());
    }

    #[test]
    fn tui_radar_and_titler() {
        let me = Uuid::from_u128(1);
        let mut w = World::new(me);
        let h = (256_000u64 << 32) | 256_000;
        w.main_region(h);
        let mut att = seen(12, 30, 11, false, Vec3::ZERO, "Lady Ash\nHP 100", None);
        att.attach_item = Some(Uuid::from_u128(99));
        w.seen(
            h,
            &[
                seen(10, 1, 0, true, Vec3::new(100.0, 100.0, 20.0), "", Some("Me")),
                seen(11, 2, 0, true, Vec3::new(105.0, 100.0, 22.0), "", Some("Ash")),
                att,
                seen(13, 31, 12, false, Vec3::ZERO, "child line", None),
            ],
        );
        w.coarse(h, &[(Uuid::from_u128(3), Vec3::new(230.0, 100.0, 20.0))]);
        let r = w.radar();
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].name, "Ash");
        assert!((r[0].distance - 29.0f64.sqrt()).abs() < 1e-4);
        assert_eq!(Band::of(r[0].distance), Band::Whisper);
        assert!(r[1].coarse && Band::of(r[1].distance) == Band::Region);
        assert_eq!(
            w.titler(Uuid::from_u128(2)),
            vec!["Lady Ash\nHP 100".to_owned(), "child line".to_owned()]
        );
        assert_eq!(w.killed(h, &[12]), vec![Uuid::from_u128(30)]);
        assert_eq!(w.take_legacy_name_requests(), vec![Uuid::from_u128(3)]);
        assert!(w.take_display_name_requests().is_empty());
        w.display_names_cap = true;
        assert_eq!(w.take_display_name_requests().len(), 3);
    }

    #[test]
    fn tui_three_tier_avatar_names_and_deduplication() {
        let ney_id = Uuid::parse_str("d8f7f157-068a-4555-9ee4-ba9821fbe9bc").expect("uuid");
        let ney = AvatarName::from_data(
            &AvatarNameData {
                id: ney_id,
                username: "fae.charm".into(),
                display_name: "иєу кσяνíη иєρєnthє".into(),
                legacy_first: "Fae".into(),
                legacy_last: "Charm".into(),
                is_default: false,
                next_update: 0.0,
            },
            None,
        );
        assert_eq!(ney.format_list(ListNameFormat::Legacy), "Fae Charm");
        assert_eq!(ney.format_list(ListNameFormat::Username), "fae.charm");
        assert_eq!(ney.complete_name(), "иєу кσяνíη иєρєnthє (fae.charm)");
        assert_eq!(ney.account_line(), "Fae Charm (fae.charm)");

        // Even when is_default is false because someone manually set their
        // display name to their own legacy name, "(kit.ristow)" is omitted.
        let kit = AvatarName::from_data(
            &AvatarNameData {
                id: Uuid::from_u128(2),
                username: "kit.ristow".into(),
                display_name: "Kit Ristow".into(),
                legacy_first: "Kit".into(),
                legacy_last: "Ristow".into(),
                is_default: false,
                next_update: 0.0,
            },
            None,
        );
        assert_eq!(kit.complete_name(), "Kit Ristow");
        assert_eq!(kit.account_line(), "Kit Ristow (kit.ristow)");

        let kit_alt = AvatarName::from_data(
            &AvatarNameData {
                id: Uuid::from_u128(3),
                username: "before.sunrise".into(),
                display_name: "Kit Ristow".into(),
                legacy_first: "Before".into(),
                legacy_last: "Sunrise".into(),
                is_default: false,
                next_update: 0.0,
            },
            None,
        );
        assert_eq!(kit_alt.complete_name(), "Kit Ristow (before.sunrise)");

        let resident = AvatarName::from_legacy("llSay", "Resident");
        assert_eq!(resident.format_list(ListNameFormat::Legacy), "llSay");
        assert_eq!(resident.complete_name(), "llSay");

        assert_eq!(dedup_object_sender("Kit Ristow (kit.ristow)"), "Kit Ristow");
        assert_eq!(dedup_object_sender("Ney Korvin (fae.charm)"), "Ney Korvin (fae.charm)");
        assert_eq!(dedup_object_sender("305 HUD (v1.1.5)"), "305 HUD (v1.1.5)");
    }

    #[test]
    fn tui_sit_targets_are_named_after_their_object() {
        let me = Uuid::from_u128(1);
        let mut w = World::new(me);
        let h = (256_000u64 << 32) | 256_000;
        w.main_region(h);
        let turned = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
        let mut root = seen(20, 40, 0, false, Vec3::new(110.0, 100.0, 20.0), "", None);
        root.rotation = turned;
        let mut seat = seen(21, 41, 20, false, Vec3::new(2.0, 0.0, 0.0), "Sit here\nmore", None);
        seat.click_action = 1;
        w.seen(
            h,
            &[seen(10, 1, 0, true, Vec3::new(100.0, 100.0, 20.0), "", Some("Me")), root, seat],
        );

        // The seat prim is placed through its turned root: 2 m north of it.
        let t = &w.sit_targets(64.0)[0];
        assert_eq!(t.id, Uuid::from_u128(41));
        assert!((t.offset - Vec3::new(10.0, 2.0, 0.0)).length() < 1e-3);
        assert!(!t.named);
        assert!(t.label.contains(tr!("tui-object-name-pending")));

        let asked = w.take_property_requests(64.0, 8);
        assert_eq!(asked, vec![Uuid::from_u128(40), Uuid::from_u128(41)]);
        assert!(w.take_property_requests(64.0, 8).is_empty());
        let props = |id, name: &str| aurora_net::build::ObjectProps {
            object_id: Uuid::from_u128(id),
            name: name.into(),
            ..Default::default()
        };
        w.set_props(&[props(40, "Bar stool"), props(41, "Object")]);
        let t = &w.sit_targets(64.0)[0];
        assert!(t.named);
        assert_eq!(t.label, sit_label(Some("Bar stool"), Some("Object"), "", "Sit here"));
        assert!(t.label.starts_with("Bar stool") && t.label.contains("Sit here"));
        assert!(!t.label.contains("more"));
    }

    #[test]
    fn tui_sit_label_falls_back() {
        assert_eq!(sit_label(Some("Couch"), Some("Left seat"), "", ""), "Couch: Left seat");
        assert_eq!(sit_label(Some("Couch"), Some("Couch"), "", ""), "Couch");
        assert_eq!(sit_label(Some("Primitive"), None, "", ""), tr!("tui-object-unnamed"));
        assert_eq!(sit_label(None, None, "", ""), tr!("tui-object-name-pending"));
        let pending = sit_label(None, Some("Rug"), "Relax", "");
        assert!(pending.starts_with("Rug, ") && pending.contains(tr!("tui-object-name-pending")));
        assert!(pending.ends_with(&tr!("tui-sit-text", text = "Relax")));
    }

    #[test]
    fn tui_in_front_and_directions() {
        let target = Vec3::new(50.0, 50.0, 20.0);
        // Facing north: land 1.5 m north of them, looking back south.
        let north = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
        let (dest, look) = in_front(target, Some(north), Vec3::ZERO);
        assert!((dest - Vec3::new(50.0, 51.5, 20.5)).length() < 1e-4);
        assert!((look - Vec3::new(0.0, -1.0, 0.0)).length() < 1e-4);
        // Facing unknown: land on my side of them.
        let (dest, look) = in_front(target, None, Vec3::new(40.0, 50.0, 20.0));
        assert!((dest - Vec3::new(48.5, 50.0, 20.5)).length() < 1e-4);
        assert!((look - Vec3::X).length() < 1e-4);

        assert_eq!(compass(1.0, 0.0), "tui-dir-e");
        assert_eq!(compass(1.0, 1.0), "tui-dir-ne");
        assert_eq!(compass(0.0, -3.0), "tui-dir-s");
        assert_eq!(compass(-1.0, 0.1), "tui-dir-w");
        assert_eq!(describe(Vec3::new(0.2, 0.3, 0.5)), tr!("tui-place-here"));
        let place = tr!("tui-place", distance = 12i64, direction = aurora_i18n::text("tui-dir-n"));
        assert_eq!(describe(Vec3::new(0.0, 12.0, 1.0)), place);
        assert_eq!(
            describe(Vec3::new(0.0, 12.0, -5.0)),
            format!("{place}, {}", tr!("tui-below", height = 5i64))
        );
    }

    #[test]
    fn tui_mentions_whole_words() {
        let names = vec!["Ash".to_owned(), "ash.resident".to_owned()];
        assert!(mentions("hey ash!", &names));
        assert!(!mentions("the ashes", &names));
        assert!(mentions("ash.resident: hi", &names));
    }
}
