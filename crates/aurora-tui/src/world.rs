// Original copyright notices of the code this file ports or follows, from the
// Second Life viewer and Firestorm sources (indra/):
//   newview/fsradar.cpp, newview/fsradarentry.cpp
//     Copyright (c) 2013 Ansariel Hiller @ Second Life
//     originally LGPL 2.1 only
//   newview/llworld.cpp, newview/llvoavatar.cpp, newview/llhudtext.cpp
//     Copyright (C) 2010, Linden Research, Inc.
//     originally LGPL 2.1 only
// Firestorm's changes to these sources: Copyright (C) The Phoenix Firestorm
// Project, Inc. Translated to Rust and modified by the Aurora Viewer
// contributors from October 2026 on (dates in the Git history). LGPL 2.1 code
// is distributed here under GPL-3.0-or-later.
// See NOTICE.md.

//! What the sidekick keeps of the world: the conversation buffers, the
//! avatars around (FSRadar: full updates first, coarse locations for the
//! rest of the region) and the few object fields a text client uses (who
//! sits where, attachments, and their floating text for the titlers). No
//! geometry, texture, sound or particle is kept.

use aurora_net::objects::ObjectUpdate;
use aurora_net::{RegionHandle, handle_to_origin};
use glam::{DVec3, Vec3};
use std::collections::{HashMap, HashSet, VecDeque};
use uuid::Uuid;

/// Lines kept per buffer: enough scroll-back for a scene, bounded for the
/// Pi's dozen instances.
const MAX_LINES: usize = 1500;
/// CLICK_ACTION_SIT (lltool.h).
const CLICK_ACTION_SIT: u8 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Say,
    Emote,
    Own,
    Object,
    OwnerSay,
    System,
}

#[derive(Debug, Clone)]
pub struct Line {
    pub time: String,
    pub who: String,
    pub text: String,
    pub kind: LineKind,
    pub mention: bool,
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

/// HH:MM, local time.
pub fn clock() -> String {
    #[cfg(unix)]
    {
        // SAFETY: time and localtime_r only write the given struct.
        unsafe {
            let t = libc::time(std::ptr::null_mut());
            let mut tm: libc::tm = std::mem::zeroed();
            if !libc::localtime_r(&t, &mut tm).is_null() {
                return format!("{:02}:{:02}", tm.tm_hour, tm.tm_min);
            }
        }
    }
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    format!("{:02}:{:02}", secs / 3600 % 24, secs / 60 % 60)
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
                Some(if last.is_empty() || last == "Resident" {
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
    by_id: HashMap<Uuid, (RegionHandle, u32)>,
    coarse: HashMap<Uuid, (RegionHandle, Vec3)>,
    typing: HashSet<Uuid>,
    /// id → (display name, username).
    pub names: HashMap<Uuid, (String, String)>,
    asked: HashSet<Uuid>,
    to_ask: Vec<Uuid>,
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
        self.region = handle;
        self.region_name = self.regions.get(&handle).cloned().unwrap_or_default();
        // Only the agent's region is kept (neighbours are refused anyway).
        self.objects.retain(|(h, _), _| *h == handle);
        self.by_id.retain(|_, (h, _)| *h == handle);
        self.coarse.retain(|_, (h, _)| *h == handle);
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
        let mut pos = o.position;
        let mut parent = o.parent;
        // Seats and attachments nest a few levels at most.
        for _ in 0..4 {
            if parent == 0 {
                break;
            }
            match self.objects.get(&(handle, parent)) {
                Some(p) => {
                    pos += p.position;
                    parent = p.parent;
                }
                None => break,
            }
        }
        pos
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
            if avatar && !self.names.contains_key(&u.full_id) && self.asked.insert(u.full_id) {
                self.to_ask.push(u.full_id);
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
                    owner: u.owner_id,
                    text: u.text.clone(),
                    click_sit: u.click_action == CLICK_ACTION_SIT,
                    attach_item,
                    name,
                },
            );
        }
    }

    pub fn terse(&mut self, handle: RegionHandle, local: u32, position: Vec3) {
        if let Some(o) = self.objects.get_mut(&(handle, local)) {
            o.position = position;
        }
    }

    /// Returns the ids of the objects removed.
    pub fn killed(&mut self, handle: RegionHandle, locals: &[u32]) -> Vec<Uuid> {
        let mut gone = Vec::new();
        for l in locals {
            if let Some(o) = self.objects.remove(&(handle, *l)) {
                self.by_id.remove(&o.full_id);
                gone.push(o.full_id);
            }
        }
        gone
    }

    pub fn coarse(&mut self, handle: RegionHandle, positions: &[(Uuid, Vec3)]) {
        if handle != self.region {
            return;
        }
        self.coarse.retain(|_, (h, _)| *h != handle);
        for (id, pos) in positions {
            self.coarse.insert(*id, (handle, *pos));
            if !self.names.contains_key(id) && self.asked.insert(*id) {
                self.to_ask.push(*id);
            }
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
            .map(|id| self.name_of(*id))
            .collect()
    }

    pub fn take_name_requests(&mut self) -> Vec<Uuid> {
        std::mem::take(&mut self.to_ask)
    }

    pub fn ask_name(&mut self, id: Uuid) {
        if !id.is_nil() && !self.names.contains_key(&id) && self.asked.insert(id) {
            self.to_ask.push(id);
        }
    }

    pub fn name_of(&self, id: Uuid) -> String {
        if let Some((display, _)) = self.names.get(&id) {
            return display.clone();
        }
        self.by_id
            .get(&id)
            .and_then(|k| self.objects.get(k))
            .and_then(|o| o.name.clone())
            .unwrap_or_else(|| "…".into())
    }

    pub fn set_name(&mut self, id: Uuid, display: String, username: String) {
        for b in &mut self.buffers {
            if b.kind == BufferKind::Im(id) {
                b.title.clone_from(&display);
            }
        }
        self.names.insert(id, (display, username));
    }

    /// The object the agent sits on.
    pub fn sitting_on(&self) -> Option<Uuid> {
        let (h, l) = *self.by_id.get(&self.agent)?;
        let seat = self.objects.get(&(h, l))?.parent;
        (seat != 0).then(|| self.objects.get(&(h, seat)).map(|o| o.full_id)).flatten()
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
        let (name, username) = self.names.get(&id).cloned().unwrap_or_else(|| (self.name_of(id), String::new()));
        Nearby {
            id,
            name,
            username,
            distance: pos.distance(me),
            dz: pos.z - me.z,
            typing: self.typing.contains(&id),
            sitting,
            coarse,
        }
    }

    /// Where an avatar stands (global), when known.
    pub fn avatar_global(&self, id: Uuid) -> Option<DVec3> {
        if let Some(&(h, l)) = self.by_id.get(&id)
            && let Some(o) = self.objects.get(&(h, l))
        {
            return Some(Self::global(h, self.absolute(h, o)));
        }
        self.coarse.get(&id).map(|(h, p)| Self::global(*h, *p))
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

    /// Objects one can sit on nearby, nearest first: (id, label, distance).
    /// Prims with a sit click action, and texted roots, within `range`.
    pub fn sit_targets(&self, range: f32) -> Vec<(Uuid, String, f32)> {
        let me = self.self_position();
        let mut out: Vec<(Uuid, String, f32)> = self
            .objects
            .iter()
            .filter(|((h, _), o)| *h == self.region && !o.pcode_avatar && o.attach_item.is_none())
            .filter(|(_, o)| {
                o.click_sit
                    || (o.parent == 0 && !o.text.is_empty())
                    || !self.objects.contains_key(&(self.region, o.parent)) && o.parent == 0 && o.owner == self.agent
            })
            .filter(|((h, _), o)| {
                // Not an attachment's prim.
                self.objects
                    .get(&(*h, o.parent))
                    .is_none_or(|p| !p.pcode_avatar && p.attach_item.is_none())
            })
            .map(|((h, _), o)| {
                let d = self.absolute(*h, o).distance(me);
                let label = o
                    .text
                    .lines()
                    .next()
                    .filter(|t| !t.is_empty())
                    .map_or_else(|| aurora_i18n::tr!("tui-sit-target").to_owned(), str::to_owned);
                (o.full_id, label, d)
            })
            .filter(|(_, _, d)| *d <= range)
            .collect();
        out.sort_by(|a, b| a.2.total_cmp(&b.2));
        out.truncate(20);
        out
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

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(w.take_name_requests().len(), 3);
    }

    #[test]
    fn tui_mentions_whole_words() {
        let names = vec!["Ash".to_owned(), "ash.resident".to_owned()];
        assert!(mentions("hey ash!", &names));
        assert!(!mentions("the ashes", &names));
        assert!(mentions("ash.resident: hi", &names));
    }
}
