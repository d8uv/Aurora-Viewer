// Original copyright notices of the code this file ports or follows, from the
// Second Life viewer and Firestorm sources (indra/):
//   newview/ao.cpp
//     Copyright (C) 2010, Linden Research, Inc.
//     Copyright (C) 2011, Zi Ree @ Second Life
//     originally LGPL 2.1 only
//   newview/aoengine.cpp, newview/aoengine.h, newview/aoset.cpp,
//   newview/aoset.h
//     Copyright (C) 2011, Zi Ree @ Second Life
//     originally LGPL 2.1 only
//   llcharacter/llanimationstates.cpp
//     Copyright (C) 2010, Linden Research, Inc.
//     originally LGPL 2.1 only
// Firestorm's changes to these sources: Copyright (C) The Phoenix Firestorm
// Project, Inc. Translated to Rust and modified by the Aurora Viewer
// contributors from October 2026 on (dates in the Git history). LGPL 2.1 code
// is distributed here under GPL-3.0-or-later.
// See NOTICE.md.

//! Headless built-in AO. It reads the same inventory folders as the desktop
//! viewer's `ao/` (`#Aurora/Aurora AO`, `#Firestorm/#AO`, `Animation
//! Overrides`), with the same set and state folder names (`Name:SO:**`,
//! `Standing:CT30:RN`, ZHAO aliases such as `Stand.1`).
//!
//! Difference from the desktop viewer and Firestorm, which replace the
//! default motion in the local skeleton: there is no skeleton here, so the
//! state is read from the server's list of our playing animations
//! (`AvatarAnimation`), and the override is started and stopped with
//! `AgentAnimation`. Stock stands are stopped while overridden, as in
//! AOEngine::enable; stock sits stay authoritative for the sit/stand transition.

use crate::inventory::{AT_ANIMATION, AT_LINK, Inventory};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use uuid::Uuid;

#[path = "../../aurora-viewer/src/ao/cycle.rs"]
pub mod cycle;
use cycle::Cursor;
pub use cycle::Cycle;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum State {
    Standing,
    Walking,
    Running,
    Sitting,
    GroundSit,
    Crouching,
    CrouchWalk,
    Landing,
    SoftLanding,
    StandingUp,
    Falling,
    FlyingDown,
    FlyingUp,
    Flying,
    FlyingSlow,
    Hovering,
    Jumping,
    PreJumping,
    TurningRight,
    TurningLeft,
}

impl State {
    const ALL: [State; 20] = [
        State::Standing,
        State::Walking,
        State::Running,
        State::Sitting,
        State::GroundSit,
        State::Crouching,
        State::CrouchWalk,
        State::Landing,
        State::SoftLanding,
        State::StandingUp,
        State::Falling,
        State::FlyingDown,
        State::FlyingUp,
        State::Flying,
        State::FlyingSlow,
        State::Hovering,
        State::Jumping,
        State::PreJumping,
        State::TurningRight,
        State::TurningLeft,
    ];

    /// AOSet::stateNames (aoset.cpp), as the desktop's `State::name`.
    pub fn name(self) -> &'static str {
        match self {
            State::Standing => "Standing",
            State::Walking => "Walking",
            State::Running => "Running",
            State::Sitting => "Sitting",
            State::GroundSit => "Sitting On Ground",
            State::Crouching => "Crouching",
            State::CrouchWalk => "Crouch Walking",
            State::Landing => "Landing",
            State::SoftLanding => "Soft Landing",
            State::StandingUp => "Standing Up",
            State::Falling => "Falling",
            State::FlyingDown => "Flying Down",
            State::FlyingUp => "Flying Up",
            State::Flying => "Flying",
            State::FlyingSlow => "Flying Slow",
            State::Hovering => "Hovering",
            State::Jumping => "Jumping",
            State::PreJumping => "Pre Jumping",
            State::TurningRight => "Turning Right",
            State::TurningLeft => "Turning Left",
        }
    }

    /// The state names and the ZHAO-II aliases (AOSet::mStateNames).
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.name() == name).or(match name {
            "Stand.1" | "Stand.2" | "Stand.3" => Some(State::Standing),
            "Walk.N" => Some(State::Walking),
            "Sit.N" => Some(State::Sitting),
            "Sit.G" => Some(State::GroundSit),
            "Crouch" => Some(State::Crouching),
            "Walk.C" => Some(State::CrouchWalk),
            "Land.N" => Some(State::Landing),
            "Stand.U" => Some(State::StandingUp),
            "Hover.D" => Some(State::FlyingDown),
            "Hover.U" => Some(State::FlyingUp),
            "Fly.N" => Some(State::Flying),
            "Hover.N" => Some(State::Hovering),
            "Jump.N" => Some(State::Jumping),
            "Jump.P" => Some(State::PreJumping),
            "Turn.R" => Some(State::TurningRight),
            "Turn.L" => Some(State::TurningLeft),
            _ => None,
        })
    }

    /// The default motion of the state (ANIM_AGENT_*, llanimationstates.cpp).
    pub fn motion(self) -> Uuid {
        Uuid::from_u128(match self {
            State::Standing => 0x2408fe9e_df1d_1d7d_f4ff_1384fa7b350f,
            State::Walking => 0x6ed24bd8_91aa_4b12_ccc7_c97c857ab4e0,
            State::Running => 0x05ddbff8_aaa9_92a1_2b74_8fe77a29b445,
            State::Sitting => 0x1a5fe8ac_a804_8a5d_7cbd_56bd83184568,
            State::GroundSit => 0x1a2bd58e_87ff_0df8_0b4c_53e047b0bb6e,
            State::Crouching => 0x201f3fdf_cb1f_dbec_201f_7333e328ae7c,
            State::CrouchWalk => 0x47f5f6fb_22e5_ae44_f871_73aaaf4a6022,
            State::Landing => 0x7a17b059_12b2_41b1_570a_186368b6aa6f,
            State::SoftLanding => 0xf4f00d6e_b9fe_9292_f4cb_0ae06ea58d57,
            State::StandingUp => 0x3da1d753_028a_5446_24f3_9c9b856d9422,
            State::Falling => 0x666307d9_a860_572d_6fd4_c3ab8865c094,
            State::FlyingDown => 0x20f063ea_8306_2562_0b07_5c853b37b31e,
            State::FlyingUp => 0x62c5de58_cb33_5743_3d07_9e4cd4352864,
            State::Flying => 0xaec4610c_757f_bc4e_c092_c6e9caf18daf,
            State::FlyingSlow => 0x2b5a38b2_5e00_3a97_a495_4c826bc443e6,
            State::Hovering => 0x4ae8016b_31b9_03bb_c401_b1ea941db41d,
            State::Jumping => 0x2305bd75_1ca9_b03b_1faa_b176b8a8c49e,
            State::PreJumping => 0x7a4e87fe_de39_6fcb_6223_024b00893244,
            State::TurningRight => 0x2d6daa51_3192_6794_8e2e_a15f8338ec30,
            State::TurningLeft => 0x56e0ba0d_4a9f_7f27_6117_32f2ebbf6135,
        })
    }

    /// The state a playing server motion stands for, including the sit and
    /// stand variants AOEngine::override maps (aoengine.cpp).
    fn of_motion(id: Uuid) -> Option<Self> {
        const EXTRA: [(u128, State); 7] = [
            (0xb1709c8d_ecd3_54a1_4f28_d55ac0840782, State::Sitting),
            (0x245f3c54_f1c0_bf2e_811f_46d8eeb386e7, State::Sitting),
            (0x1c7600d6_661f_b87b_efe2_d7421eb93c86, State::GroundSit),
            (0x15468e00_3400_bb66_cecc_646d7c14458e, State::Standing),
            (0x370f3a20_6ca6_9971_848c_9a01bc42ae3c, State::Standing),
            (0x42b46214_4b44_79ae_deb8_0df61424ff4b, State::Standing),
            (0xf22fed8b_a5ed_2c93_64d5_bdd8b93c889f, State::Standing),
        ];
        Self::ALL
            .into_iter()
            .find(|s| s.motion() == id)
            .or_else(|| EXTRA.iter().find(|(u, _)| Uuid::from_u128(*u) == id).map(|(_, s)| *s))
    }

    /// Which state wins when several default motions play at once.
    fn rank(self) -> u8 {
        match self {
            State::Sitting | State::GroundSit => 9,
            State::StandingUp | State::Landing | State::SoftLanding | State::PreJumping | State::Jumping => 8,
            State::FlyingDown | State::FlyingUp | State::Hovering | State::Flying | State::FlyingSlow | State::Falling => 7,
            State::CrouchWalk | State::Walking | State::Running => 6,
            State::Crouching => 5,
            State::TurningLeft | State::TurningRight => 4,
            State::Standing => 1,
        }
    }

    /// The state among the playing motions of our avatar.
    pub fn current(playing: &[Uuid]) -> Option<Self> {
        playing.iter().filter_map(|id| Self::of_motion(*id)).max_by_key(|s| s.rank())
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Slot {
    pub cycle: Cycle,
    /// (name, animation asset id), in the folder's order.
    pub anims: Vec<(String, Uuid)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Set {
    pub id: Uuid,
    pub name: String,
    pub sits: bool,
    pub default: bool,
    pub states: HashMap<State, Slot>,
}

/// The AO folder roots, newest layout first (desktop `ao/inventory.rs`).
fn root(inv: &Inventory) -> Option<Uuid> {
    let aurora = inv.child(inv.root, "#Aurora");
    aurora
        .and_then(|b| inv.child(b, "Aurora AO").or_else(|| inv.child(b, "AO")))
        .or_else(|| inv.child(inv.root, "#Firestorm").and_then(|f| inv.child(f, "#AO")))
        .or_else(|| inv.child(inv.root, "Animation Overrides"))
}

/// The folders on the way to the sets, to fetch before discovery can see them.
pub fn wanted_folders(inv: &Inventory) -> Vec<Uuid> {
    let mut out = Vec::new();
    for brand in ["#Aurora", "#Firestorm"] {
        if let Some(b) = inv.child(inv.root, brand) {
            out.push(b);
        }
    }
    if let Some(r) = root(inv) {
        out.push(r);
        for set in inv.subfolders(r) {
            out.push(set.id);
            for state in inv.subfolders(set.id) {
                out.push(state.id);
            }
        }
    }
    out
}

/// The sets as far as the inventory is loaded, and the originals of links
/// still to fetch.
pub fn discover(inv: &Inventory) -> (Vec<Set>, Vec<Uuid>) {
    let mut missing = Vec::new();
    let Some(r) = root(inv) else {
        return (Vec::new(), missing);
    };
    let mut sets = Vec::new();
    for folder in inv.subfolders(r) {
        let params: Vec<_> = folder.name.split(':').collect();
        let Some(name) = params.first().filter(|n| !n.is_empty()) else {
            continue;
        };
        let mut set = Set {
            id: folder.id,
            name: (*name).into(),
            sits: params.contains(&"SO"),
            default: params.contains(&"**"),
            states: HashMap::new(),
        };
        for sf in inv.subfolders(folder.id) {
            let params: Vec<_> = sf.name.split(':').collect();
            let Some(state) = State::parse(params[0]) else {
                continue;
            };
            let mut slot = Slot {
                cycle: Cycle::parse(&params),
                anims: Vec::new(),
            };
            // The state's own links, then those of its groups (subfolders).
            let mut folders = vec![sf.id];
            folders.extend(inv.subfolders(sf.id).iter().map(|g| g.id));
            let mut found: Vec<(i32, String, Uuid)> = Vec::new();
            for f in folders {
                for link in inv.items_in(f) {
                    if link.asset_type != AT_LINK || link.inv_type != 19 {
                        continue;
                    }
                    match inv.items.get(&link.asset_id).filter(|o| o.asset_type == AT_ANIMATION) {
                        Some(o) if !o.asset_id.is_nil() => {
                            let order = link.desc.trim().parse::<i32>().ok().filter(|n| *n >= 0).unwrap_or(i32::MAX);
                            found.push((order, link.name.clone(), o.asset_id));
                        }
                        Some(_) => {}
                        None => missing.push(link.asset_id),
                    }
                }
            }
            found.sort();
            slot.anims = found.into_iter().map(|(_, n, a)| (n, a)).collect();
            if !slot.anims.is_empty() {
                set.states.insert(state, slot);
            }
        }
        sets.push(set);
    }
    (sets, missing)
}

pub struct Ao {
    pub enabled: bool,
    /// The sit override, when the set allows it (`SO`).
    pub sits: bool,
    pub sets: Vec<Set>,
    pub selected: usize,
    pub state: Option<State>,
    /// Furniture scripts can stop every stock sit; the avatar parent still
    /// tells us not to hold a suppressed stand over their pose.
    pub on_object: bool,
    /// The override playing, and its index in its slot.
    pub playing: Option<(State, usize, Uuid)>,
    state_since: Instant,
    cursors: HashMap<State, Cursor>,
    cycle_overrides: HashMap<(Uuid, State), Cycle>,
    signals: Vec<Uuid>,
    suppressed_stands: Vec<Uuid>,
    confirmed: bool,
    requested: Instant,
    retries: u8,
    rng: u64,
}

impl Ao {
    pub fn new(enabled: bool) -> Self {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9e37_79b9);
        Ao {
            enabled,
            sits: true,
            sets: Vec::new(),
            selected: 0,
            state: None,
            on_object: false,
            playing: None,
            state_since: Instant::now(),
            cursors: HashMap::new(),
            cycle_overrides: HashMap::new(),
            signals: Vec::new(),
            suppressed_stands: Vec::new(),
            confirmed: false,
            requested: Instant::now(),
            retries: 0,
            rng: seed | 1,
        }
    }

    fn random(rng: &mut u64, n: usize) -> usize {
        // xorshift64: a pick among a handful of animations needs no more.
        *rng ^= *rng << 13;
        *rng ^= *rng >> 7;
        *rng ^= *rng << 17;
        (*rng % n.max(1) as u64) as usize
    }

    /// New sets from discovery; keeps the selected set by id.
    pub fn set_sets(&mut self, mut sets: Vec<Set>) {
        let keep = self.sets.get(self.selected).map(|s| s.id);
        for set in &mut sets {
            for (state, slot) in &mut set.states {
                if let Some(cycle) = self.cycle_overrides.get(&(set.id, *state)) {
                    slot.cycle = cycle.clone();
                }
            }
        }
        self.sets = sets;
        self.selected = keep
            .and_then(|id| self.sets.iter().position(|s| s.id == id))
            .or_else(|| self.sets.iter().position(|s| s.default))
            .unwrap_or(0);
        if keep != self.set().map(|s| s.id) {
            self.cursors.clear();
        }
    }

    pub fn set(&self) -> Option<&Set> {
        self.sets.get(self.selected)
    }

    /// The animation the current state should play now, or None.
    fn wanted(&self, state: Option<State>) -> Option<&Slot> {
        let state = state?;
        let set = self.set()?;
        if !self.enabled || (state == State::Sitting && !(set.sits && self.sits)) {
            return None;
        }
        set.states.get(&state).filter(|s| !s.anims.is_empty())
    }

    /// Feeds the server's list of our playing animations and the clock;
    /// returns the AgentAnimation changes to send.
    pub fn update(&mut self, now: Instant, playing: Option<&[Uuid]>) -> Vec<(Uuid, bool)> {
        let previous_state = self.state;
        if let Some(p) = playing {
            self.signals = p.to_vec();
            if self.playing.is_some_and(|(_, _, id)| p.contains(&id)) {
                self.confirmed = true;
            }
        }
        // Stopping our stock stand must not look like the avatar stopped
        // standing. A real movement signal or seat parent replaces this hold.
        self.state = if self.on_object {
            State::current(&self.signals).filter(|state| *state == State::Sitting)
        } else {
            State::current(&self.signals)
                .or_else(|| (!self.suppressed_stands.is_empty() && self.state == Some(State::Standing)).then_some(State::Standing))
        };
        if self.state != previous_state {
            self.state_since = now;
        }
        for (state, cursor) in &mut self.cursors {
            if self.state != Some(*state) {
                cursor.signal = None;
                cursor.next = None;
            }
        }
        let state = self.state;
        let mut out = Vec::new();
        let Some(slot) = self.wanted(state).cloned() else {
            for cursor in self.cursors.values_mut() {
                cursor.signal = None;
                cursor.next = None;
            }
            if let Some((_, _, anim)) = self.playing.take() {
                out.push((anim, false));
            }
            if !self.suppressed_stands.is_empty() && state == Some(State::Standing) {
                out.push((State::Standing.motion(), true));
            }
            self.suppressed_stands.clear();
            return out;
        };
        let state = state.expect("wanted() needs a state");
        let rng = &mut self.rng;
        let (index, _) = self
            .cursors
            .entry(state)
            .or_default()
            .pick(slot.anims.len(), &slot.cycle, self.state_since, now, &mut |n| Self::random(rng, n))
            .expect("wanted() excludes empty slots");
        if state == State::Standing {
            for id in &self.signals {
                if State::of_motion(*id) == Some(State::Standing) && *id != slot.anims[index].1 && !self.suppressed_stands.contains(id) {
                    out.push((*id, false));
                    self.suppressed_stands.push(*id);
                }
            }
        } else {
            self.suppressed_stands.clear();
        }
        self.switch(now, state, index, &slot, &mut out);
        // A reliable packet can be acknowledged before the simulator actually
        // accepts its animation (notably during arrival). Bound recovery, and
        // never restart a confirmed one-shot when it ends naturally.
        if !self.confirmed && now.saturating_duration_since(self.requested) >= Duration::from_secs(2) {
            if self.retries < 3 {
                self.retries += 1;
                self.requested = now;
                let id = slot.anims[index].1;
                log::warn!("AO start not confirmed; retry {} for {id}", self.retries);
                out.push((id, true));
            } else if self.retries == 3 {
                self.retries += 1;
                log::error!("AO start was not confirmed after three retries");
            }
        }
        out
    }

    fn switch(&mut self, now: Instant, state: State, index: usize, slot: &Slot, out: &mut Vec<(Uuid, bool)>) {
        let anim = slot.anims[index].1;
        if self.playing.is_some_and(|(s, i, a)| s == state && i == index && a == anim) {
            return;
        }
        if let Some((_, _, old)) = self.playing.take()
            && old != anim
        {
            out.push((old, false));
        }
        out.push((anim, true));
        self.playing = Some((state, index, anim));
        self.requested = now;
        self.confirmed = self.signals.contains(&anim);
        self.retries = 0;
    }

    /// The new region must receive its own start, even for the same AO slot.
    pub fn region_changed(&mut self) {
        self.state = None;
        self.cursors.clear();
        self.playing = None;
        self.signals.clear();
        self.suppressed_stands.clear();
        self.confirmed = false;
    }

    /// `n` / `N`: the next or previous animation of the current state.
    pub fn step(&mut self, now: Instant, forward: bool) -> Vec<(Uuid, bool)> {
        let mut out = Vec::new();
        let Some(slot) = self.wanted(self.state).cloned() else {
            return out;
        };
        let state = self.state.expect("wanted() needs a state");
        let n = slot.anims.len();
        let i = self.playing.filter(|(s, _, _)| *s == state).map(|(_, i, _)| i).unwrap_or(0);
        let next = if forward { (i + 1) % n } else { (i + n - 1) % n };
        let cursor = self.cursors.entry(state).or_default();
        cursor.index = next;
        cursor.next = None;
        cursor.manual = true;
        self.switch(now, state, next, &slot, &mut out);
        out.extend(self.update(now, None));
        out
    }

    pub fn toggle(&mut self, now: Instant) -> Vec<(Uuid, bool)> {
        self.enabled = !self.enabled;
        self.update(now, None)
    }

    pub fn toggle_sits(&mut self, now: Instant) -> Vec<(Uuid, bool)> {
        self.sits = !self.sits;
        self.update(now, None)
    }

    pub fn cycle(&self) -> Option<&Cycle> {
        Some(&self.set()?.states.get(&self.state.unwrap_or(State::Standing))?.cycle)
    }

    pub fn toggle_cycle(&mut self, now: Instant) -> Vec<(Uuid, bool)> {
        let state = self.state.unwrap_or(State::Standing);
        let Some(set) = self.sets.get_mut(self.selected) else {
            return Vec::new();
        };
        let Some(slot) = set.states.get_mut(&state) else {
            return Vec::new();
        };
        slot.cycle = slot.cycle.toggled();
        self.cycle_overrides.insert((set.id, state), slot.cycle.clone());
        self.update(now, None)
    }

    pub fn select(&mut self, now: Instant, index: usize) -> Vec<(Uuid, bool)> {
        if index >= self.sets.len() {
            return Vec::new();
        }
        self.selected = index;
        self.cursors.clear();
        let mut out = Vec::new();
        if let Some((_, _, old)) = self.playing.take() {
            out.push((old, false));
        }
        out.extend(self.update(now, None));
        out
    }

    /// The selected set and simulator-confirmed animation for the Go panel.
    pub fn status(&self) -> Option<(String, String)> {
        let set = self.set()?;
        let anim = self
            .playing
            .filter(|(_, _, id)| self.signals.contains(id))
            .and_then(|(s, i, _)| set.states.get(&s).and_then(|slot| slot.anims.get(i)).map(|(n, _)| n.clone()))
            .unwrap_or_else(|| "-".into());
        Some((set.name.clone(), anim))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aurora_net::inventory::{InvFolder, InvItem};

    fn folder(id: u128, parent: u128, name: &str) -> InvFolder {
        InvFolder {
            id: Uuid::from_u128(id),
            parent: Uuid::from_u128(parent),
            name: name.into(),
            type_default: -1,
            version: 1,
            favorite: false,
            favorite_known: false,
            thumbnail: Uuid::nil(),
            thumbnail_known: false,
        }
    }

    fn inventory() -> Inventory {
        let mut inv = Inventory::new(
            Uuid::from_u128(1),
            vec![
                folder(1, 0, "My Inventory"),
                folder(2, 1, "#Firestorm"),
                folder(3, 2, "#AO"),
                folder(4, 3, "Default:SO:**"),
                folder(5, 4, "Stand.1:CT10"),
                folder(6, 4, "Sitting"),
            ],
        );
        let mut items = Vec::new();
        for (i, (parent, name, order)) in [(5u128, "Stand B", "2"), (5, "Stand A", "1"), (6, "Sit", "")]
            .into_iter()
            .enumerate()
        {
            let original = Uuid::from_u128(100 + i as u128);
            items.push(InvItem {
                id: original,
                parent: Uuid::from_u128(1),
                asset_type: AT_ANIMATION,
                asset_id: Uuid::from_u128(200 + i as u128),
                name: name.into(),
                ..Default::default()
            });
            items.push(InvItem {
                id: Uuid::from_u128(300 + i as u128),
                parent: Uuid::from_u128(parent),
                asset_type: AT_LINK,
                inv_type: 19,
                asset_id: original,
                name: name.into(),
                desc: order.into(),
                ..Default::default()
            });
        }
        inv.apply_items(&items);
        inv
    }

    #[test]
    fn tui_ao_discovers_firestorm_sets() {
        let (sets, missing) = discover(&inventory());
        assert!(missing.is_empty());
        assert_eq!(sets.len(), 1);
        let set = &sets[0];
        assert!(set.sits && set.default && set.name == "Default");
        let stand = &set.states[&State::Standing];
        assert_eq!(stand.cycle.seconds, 10.0);
        assert_eq!(
            stand.anims.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(),
            ["Stand A", "Stand B"]
        );
    }

    #[test]
    fn tui_ao_overrides_and_cycles() {
        let mut ao = Ao::new(true);
        let mut inv = inventory();
        inv.folders.get_mut(&Uuid::from_u128(5)).expect("state").name = "Stand.1:CT10:CY".into();
        ao.set_sets(discover(&inv).0);
        let t = Instant::now();
        let stand_a = Uuid::from_u128(200);
        let stand_b = Uuid::from_u128(201);
        assert_eq!(
            ao.update(t, Some(&[State::Standing.motion()])),
            vec![(State::Standing.motion(), false), (stand_a, true)]
        );
        assert!(ao.update(t + Duration::from_secs(5), Some(&[stand_a])).is_empty());
        assert_eq!(
            ao.update(t + Duration::from_secs(11), None),
            vec![(stand_a, false), (stand_b, true)]
        );
        // Sitting on an object: the sit override, while SO is on.
        let sit = Uuid::from_u128(202);
        let playing = [State::Standing.motion(), State::Sitting.motion()];
        let seated = t + Duration::from_secs(12);
        assert_eq!(ao.update(seated, Some(&playing)), vec![(stand_b, false), (sit, true)]);
        assert_eq!(ao.toggle_sits(seated), vec![(sit, false)]);
        assert!(ao.toggle(seated).is_empty());
        assert!(!ao.enabled);
    }

    #[test]
    fn tui_ao_entry_cycle_keeps_its_cursor_across_standing_transitions() {
        let mut inv = inventory();
        inv.folders.get_mut(&Uuid::from_u128(5)).expect("state").name = "Standing:CY".into();
        let mut ao = Ao::new(true);
        ao.set_sets(discover(&inv).0);
        let t = Instant::now();
        let a = Uuid::from_u128(201);
        let b = Uuid::from_u128(200);
        assert_eq!(
            ao.update(t, Some(&[State::Standing.motion()])),
            [(State::Standing.motion(), false), (b, true)]
        );
        ao.update(t, Some(&[b]));
        assert!(ao.update(t + Duration::from_secs(60), None).is_empty(), "zero CT has no timer");
        assert_eq!(
            ao.update(t + Duration::from_secs(61), Some(&[State::Walking.motion()])),
            [(b, false)]
        );
        assert_eq!(
            ao.update(t + Duration::from_secs(62), Some(&[State::Standing.motion()])),
            [(State::Standing.motion(), false), (a, true)],
            "state re-entry advances instead of restarting the first stand"
        );
        assert_eq!(ao.step(t + Duration::from_secs(63), true), [(a, false), (b, true)]);
        assert_eq!(ao.step(t + Duration::from_secs(64), false), [(b, false), (a, true)]);
    }

    #[test]
    fn tui_ao_cy_gates_timer_and_manual_step_rearms_it() {
        let mut ao = Ao::new(true);
        ao.set_sets(discover(&inventory()).0);
        let t = Instant::now();
        let a = Uuid::from_u128(201);
        let b = Uuid::from_u128(200);
        ao.update(t, Some(&[State::Standing.motion()]));
        ao.update(t, Some(&[a]));
        assert!(
            ao.update(t + Duration::from_secs(20), None).is_empty(),
            "CT alone does not enable cycling"
        );
        assert!(ao.toggle_cycle(t + Duration::from_secs(20)).is_empty());
        assert!(ao.update(t + Duration::from_secs(29), None).is_empty());
        assert_eq!(ao.step(t + Duration::from_secs(29), true), [(a, false), (b, true)]);
        assert!(
            ao.update(t + Duration::from_secs(30), Some(&[b])).is_empty(),
            "manual selection restarts the timer"
        );
        assert!(ao.update(t + Duration::from_secs(38), None).is_empty());
        assert_eq!(ao.update(t + Duration::from_secs(39), None), [(b, false), (a, true)]);
        assert!(
            ao.update(t + Duration::from_secs(39), Some(&[a])).is_empty(),
            "echoes do not cycle again"
        );
    }

    #[test]
    fn tui_ao_quick_timer_survives_inventory_refresh_without_changing_saved_options() {
        let mut inv = inventory();
        inv.folders.get_mut(&Uuid::from_u128(5)).expect("state").name = "Standing:CY".into();
        let mut ao = Ao::new(true);
        ao.set_sets(discover(&inv).0);
        let t = Instant::now();
        let a = Uuid::from_u128(201);
        let b = Uuid::from_u128(200);
        ao.update(t, Some(&[State::Standing.motion()]));
        ao.update(t, Some(&[b]));
        ao.toggle_cycle(t);
        ao.toggle_cycle(t);
        assert_eq!(ao.cycle().expect("cycle").seconds, 30.0);
        ao.set_sets(discover(&inv).0);
        assert_eq!(ao.cycle().expect("session override").seconds, 30.0);
        assert_eq!(discover(&inv).0[0].states[&State::Standing].cycle.seconds, 0.0);
        assert!(ao.update(t + Duration::from_secs(29), None).is_empty());
        assert_eq!(ao.update(t + Duration::from_secs(30), None), [(b, false), (a, true)]);
    }

    #[test]
    fn tui_ao_holds_suppressed_stand_until_movement_and_restores_when_disabled() {
        let mut ao = Ao::new(true);
        ao.set_sets(discover(&inventory()).0);
        let t = Instant::now();
        let stand = Uuid::from_u128(201);
        ao.update(t, Some(&[State::Standing.motion()]));
        // A stop echo may precede the override's start echo.
        assert!(ao.update(t, Some(&[])).is_empty());
        assert_eq!(ao.state, Some(State::Standing));
        assert_eq!(ao.status().expect("set").1, "-");
        assert!(ao.update(t, Some(&[stand])).is_empty());
        assert_eq!(ao.status().expect("set").1, "Stand A");
        assert_eq!(ao.toggle(t), vec![(stand, false), (State::Standing.motion(), true)]);
        assert!(ao.update(t, Some(&[State::Standing.motion()])).is_empty());
        ao.toggle(t);
        assert_eq!(ao.update(t, Some(&[State::Walking.motion()])), vec![(stand, false)]);
        assert!(ao.toggle(t).is_empty(), "walking must not restart a stock stand");
    }

    #[test]
    fn tui_ao_bounds_unconfirmed_starts_and_reasserts_after_region_change() {
        let mut ao = Ao::new(true);
        ao.set_sets(discover(&inventory()).0);
        let t = Instant::now();
        let stand = Uuid::from_u128(201);
        ao.update(t, Some(&[State::Standing.motion()]));
        for seconds in 1..=9 {
            let changes = ao.update(t + Duration::from_secs(seconds), None);
            assert_eq!(
                changes,
                if [2, 4, 6].contains(&seconds) {
                    vec![(stand, true)]
                } else {
                    vec![]
                }
            );
        }
        ao.update(t + Duration::from_secs(9), Some(&[stand]));
        assert!(ao.update(t + Duration::from_secs(9), Some(&[])).is_empty());
        ao.region_changed();
        assert!(ao.update(t + Duration::from_secs(9), None).is_empty());
        assert_eq!(
            ao.update(t + Duration::from_secs(9), Some(&[State::Standing.motion()])),
            vec![(State::Standing.motion(), false), (stand, true)]
        );
    }

    #[test]
    fn tui_ao_does_not_hold_a_stand_over_furniture_without_stock_sit_signals() {
        let mut ao = Ao::new(true);
        ao.set_sets(discover(&inventory()).0);
        let t = Instant::now();
        let stand = Uuid::from_u128(201);
        let sit = Uuid::from_u128(202);
        ao.update(t, Some(&[State::Standing.motion()]));
        ao.on_object = true;
        assert_eq!(ao.update(t, Some(&[stand])), vec![(stand, false)]);
        assert!(ao.update(t, Some(&[sit])).is_empty());
        ao.on_object = false;
        assert_eq!(
            ao.update(t, Some(&[State::Standing.motion()])),
            vec![(State::Standing.motion(), false), (stand, true)]
        );
    }
}
