// Original copyright notices of the code this file ports or follows, from the
// Second Life viewer and Firestorm sources (indra/):
//   newview/llappearancemgr.cpp, newview/llappearancemgr.h,
//   newview/llattachmentsmgr.cpp, newview/llattachmentsmgr.h,
//   newview/llstartup.cpp, newview/llstartup.h, newview/llviewermenu.cpp,
//   llinventory/llfoldertype.cpp, llinventory/llfoldertype.h
//     Copyright (C) 2010-2014, Linden Research, Inc.
//     originally LGPL 2.1 only
// Firestorm's changes to these sources: Copyright (C) The Phoenix Firestorm
// Project, Inc. Translated to Rust and modified by the Aurora Viewer
// contributors from October 2026 on (dates in the Git history). LGPL 2.1 code
// is distributed here under GPL-3.0-or-later.
// See NOTICE.md.

//! The outfit, so that the avatar never shows as a cloud: at login the
//! Current Outfit folder is read, the attachments the region did not put
//! back are worn again and the server bake is requested, as the desktop
//! viewer's `world/outfit.rs` does. A saved outfit is worn by rewriting the
//! Current Outfit folder (`world/appearance.rs`, Wear), then attaching and
//! detaching the difference and asking for a new bake.

use crate::inventory::{FT_CURRENT_OUTFIT, FT_MY_OUTFITS, FT_OUTFIT, Inventory};
use aurora_net::inventory::{FolderContents, InvItem};
use aurora_net::outfits::{OutfitLink, OutfitMutation};
use aurora_net::{AttachRequest, NetCommand};
use std::collections::HashSet;
use std::time::{Duration, Instant};
use uuid::Uuid;

const AT_CLOTHING: i32 = 5;
const AT_OBJECT: i32 = 6;
const AT_BODYPART: i32 = 13;
const AT_GESTURE: i32 = 21;
const INV_OBJECT: i32 = 6;
const INV_ATTACHMENT: i32 = 17;
/// LLInventoryItemFlags::II_FLAGS_OBJECT_HAS_MULTIPLE_ITEMS (coalesced).
const COALESCED: u32 = 0x200000;

/// The region puts most attachments back by itself; wait for it.
const SETTLE: Duration = Duration::from_secs(4);
const QUIET: Duration = Duration::from_secs(4);
const NO_RESTORE: Duration = Duration::from_secs(12);
const MAX_SETTLE: Duration = Duration::from_secs(30);
const RETRY_AFTER: Duration = Duration::from_secs(30);
const FETCH_TIMEOUT: Duration = Duration::from_secs(15);

/// Names of the scripting bridges a full outfit change keeps worn.
const BRIDGES: [&str; 2] = ["#Aurora Bridge v1.0", "#Firestorm LSL Bridge"];

fn coalesced(it: &InvItem) -> bool {
    it.flags & COALESCED != 0
}

/// The objects the Current Outfit folder links to.
pub fn cof_objects(inv: &Inventory, cof: Uuid) -> Vec<Uuid> {
    let mut out = Vec::new();
    for link in inv.items_in(cof) {
        if link.asset_type != crate::inventory::AT_LINK || link.asset_id.is_nil() {
            continue;
        }
        let is_object = match inv.items.get(&link.asset_id) {
            Some(t) => t.asset_type == AT_OBJECT && !coalesced(t),
            None => matches!(link.inv_type, INV_OBJECT | INV_ATTACHMENT),
        };
        if is_object && !out.contains(&link.asset_id) {
            out.push(link.asset_id);
        }
    }
    out
}

/// RezMultipleAttachmentsFromInv where the item was last worn, added to
/// what the point holds (LLAttachmentsMgr::addAttachmentRequest).
pub fn attach_request(item: &InvItem, agent: Uuid) -> AttachRequest {
    AttachRequest {
        item_id: item.id,
        owner_id: if item.owner.is_nil() { agent } else { item.owner },
        point: 0,
        add: true,
        flags: item.flags,
        group_mask: item.group_mask,
        everyone_mask: item.everyone_mask,
        next_owner_mask: item.next_owner_mask,
        name: item.name.clone(),
        desc: item.desc.clone(),
    }
}

fn settled(now: Instant, ready_at: Instant, last_arrival: Option<Instant>) -> bool {
    let waited = now.saturating_duration_since(ready_at);
    if waited < SETTLE {
        return false;
    }
    if waited >= MAX_SETTLE {
        return true;
    }
    match last_arrival {
        Some(at) => now.saturating_duration_since(at) >= QUIET,
        None => waited >= NO_RESTORE,
    }
}

/// The links an outfit folder stands for (LLAppearanceMgr's
/// collectDescendents and removeDuplicateItems): links are followed, wearable
/// items become links, the last link to each original wins.
pub fn folder_links(inv: &Inventory, folder: Uuid) -> Vec<OutfitLink> {
    let mut links: Vec<_> = inv
        .items_in(folder)
        .into_iter()
        .filter_map(|it| {
            if matches!(it.asset_type, 24 | 25) {
                Some(OutfitLink {
                    target: it.asset_id,
                    name: it.name.clone(),
                    desc: it.desc.clone(),
                    folder: it.asset_type == 25,
                    inv_type: it.inv_type,
                })
            } else if matches!(it.asset_type, AT_CLOTHING | AT_OBJECT | AT_BODYPART | AT_GESTURE) {
                Some(OutfitLink {
                    target: it.id,
                    name: it.name.clone(),
                    desc: it.desc.clone(),
                    folder: false,
                    inv_type: it.inv_type,
                })
            } else {
                None
            }
        })
        .collect();
    let mut seen = HashSet::new();
    links.reverse();
    links.retain(|l| !l.target.is_nil() && seen.insert((l.folder, l.target)));
    links.reverse();
    links
}

/// The saved outfits under My Outfits, by name.
pub fn saved_outfits(inv: &Inventory) -> Vec<(Uuid, String)> {
    let Some(mine) = inv.find_typed(FT_MY_OUTFITS) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut stack = vec![mine];
    while let Some(f) = stack.pop() {
        for sub in inv.subfolders(f) {
            if sub.type_default == FT_OUTFIT {
                out.push((sub.id, sub.name.clone()));
            } else {
                stack.push(sub.id);
            }
        }
    }
    out.sort_by_key(|a| a.1.to_lowercase());
    out
}

/// The Current Outfit folder's next contents when `outfit` replaces it
/// (appearance.rs, Action::Wear without append): the outfit's wearables, the
/// body parts it does not replace, the bridge, and the base-outfit link.
/// Err with the originals still to fetch.
pub fn replace_plan(inv: &Inventory, cof: Uuid, outfit: Uuid) -> Result<Vec<OutfitLink>, Vec<Uuid>> {
    let links = folder_links(inv, outfit);
    let unknown: Vec<Uuid> = links
        .iter()
        .filter(|l| !l.folder && !inv.items.contains_key(&l.target))
        .map(|l| l.target)
        .collect();
    if !unknown.is_empty() {
        return Err(unknown);
    }
    let kind = |id: &Uuid| inv.items.get(id).map(|it| (it.asset_type, it.flags & 0xff));
    let mut next: Vec<OutfitLink> = links
        .into_iter()
        .filter(|l| !l.folder)
        .filter(|l| {
            inv.items.get(&l.target).is_some_and(|it| {
                matches!(it.asset_type, AT_CLOTHING | AT_OBJECT | AT_BODYPART | AT_GESTURE)
                    && !(it.asset_type == AT_OBJECT && coalesced(it))
            })
        })
        .collect();
    for old in folder_links(inv, cof).into_iter().filter(|l| !l.folder) {
        let body_kept =
            kind(&old.target).is_some_and(|(t, f)| t == AT_BODYPART && !next.iter().any(|n| kind(&n.target) == Some((AT_BODYPART, f))));
        let bridge = inv.items.get(&old.target).is_some_and(|it| BRIDGES.contains(&it.name.as_str()));
        if (body_kept || bridge) && !next.iter().any(|n| n.target == old.target) {
            next.push(old);
        }
    }
    let mut body = HashSet::new();
    let mut targets = HashSet::new();
    next.retain(|l| targets.insert(l.target) && kind(&l.target).is_none_or(|(t, f)| t != AT_BODYPART || body.insert(f)));
    next.push(OutfitLink {
        target: outfit,
        name: inv.folders.get(&outfit).map(|f| f.name.clone()).unwrap_or_default(),
        desc: String::new(),
        folder: true,
        inv_type: 8,
    });
    Ok(next)
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Stage {
    Waiting,
    FetchCof { since: Instant, attempts: u8 },
    FetchItems { since: Instant },
    Settle,
    Attaching { since: Instant, retried: bool },
    Done,
}

pub struct Outfit {
    agent: Uuid,
    stage: Stage,
    cof: Uuid,
    objects: Vec<Uuid>,
    cof_version: i32,
    /// The COF version of the last appearance the server sent for us.
    pub received_cof_version: i32,
    bake_requested: Option<i32>,
    bake_retries: u8,
    ready_at: Option<Instant>,
    last_arrival: Option<Instant>,
    worn_count: usize,
    /// The outfit being worn: the request id and the folder.
    pub wearing: Option<(Uuid, Uuid)>,
}

impl Outfit {
    pub fn new(agent: Uuid) -> Self {
        Outfit {
            agent,
            stage: Stage::Waiting,
            cof: Uuid::nil(),
            objects: Vec::new(),
            cof_version: -1,
            received_cof_version: -1,
            bake_requested: None,
            bake_retries: 0,
            ready_at: None,
            last_arrival: None,
            worn_count: 0,
            wearing: None,
        }
    }

    pub fn restoring(&self) -> bool {
        self.stage != Stage::Done
    }

    fn refetch_cof(&self, inv: &mut Inventory, out: &mut Vec<NetCommand>) {
        inv.loaded.remove(&self.cof);
        inv.pending.remove(&self.cof);
        let folders = inv.want([self.cof]);
        out.push(NetCommand::FetchInventory {
            folders,
            owner: self.agent,
            library: false,
        });
    }

    fn attach_missing(&self, inv: &Inventory, worn: &HashSet<Uuid>, out: &mut Vec<NetCommand>) {
        let reqs: Vec<_> = self
            .objects
            .iter()
            .filter(|id| !worn.contains(id))
            .filter_map(|id| inv.items.get(id))
            .map(|it| attach_request(it, self.agent))
            .collect();
        if !reqs.is_empty() {
            log::info!("outfit: attaching {} objects", reqs.len());
            out.push(NetCommand::RezAttachments(reqs));
        }
    }

    /// LLAppearanceMgr::requestServerAppearanceUpdate, skipped when the
    /// server already sent an appearance for this version.
    fn request_bake(&mut self, out: &mut Vec<NetCommand>) {
        if self.cof_version < 0
            || self.cof_version <= self.received_cof_version
            || self.bake_requested.is_some_and(|v| v >= self.cof_version)
        {
            return;
        }
        self.bake_requested = Some(self.cof_version);
        out.push(NetCommand::RequestServerAppearance {
            cof_version: self.cof_version,
        });
    }

    /// The login restore. `ready`: the region handshake is done; `worn`: the
    /// inventory ids of our attachments the region shows.
    pub fn update(&mut self, inv: &mut Inventory, worn: &HashSet<Uuid>, ready: bool, now: Instant) -> Vec<NetCommand> {
        let mut out = Vec::new();
        let count = self.objects.iter().filter(|id| worn.contains(id)).count();
        if count > self.worn_count {
            self.last_arrival = Some(now);
        }
        self.worn_count = count;
        match self.stage {
            Stage::Done => {}
            Stage::Waiting => {
                if !ready || inv.folders.is_empty() {
                    return out;
                }
                let Some(cof) = inv.find_typed(FT_CURRENT_OUTFIT) else {
                    log::warn!("outfit: no Current Outfit folder in the inventory");
                    self.stage = Stage::Done;
                    return out;
                };
                self.cof = cof;
                self.ready_at = Some(now);
                out.push(NetCommand::DummyWearablesUpdate);
                self.refetch_cof(inv, &mut out);
                self.stage = Stage::FetchCof { since: now, attempts: 1 };
            }
            Stage::FetchCof { since, attempts } => {
                if inv.loaded.contains(&self.cof) {
                    self.cof_version = inv.folders.get(&self.cof).map(|f| f.version).unwrap_or(-1);
                    self.objects = cof_objects(inv, self.cof);
                    let missing: Vec<Uuid> = self.objects.iter().filter(|id| !inv.items.contains_key(id)).copied().collect();
                    log::info!("outfit: COF version {} links {} objects", self.cof_version, self.objects.len());
                    if missing.is_empty() {
                        self.stage = Stage::Settle;
                    } else {
                        out.push(NetCommand::FetchItems {
                            items: missing,
                            owner: self.agent,
                        });
                        self.stage = Stage::FetchItems { since: now };
                    }
                } else if now.duration_since(since) > FETCH_TIMEOUT {
                    if attempts < 3 {
                        self.refetch_cof(inv, &mut out);
                        self.stage = Stage::FetchCof {
                            since: now,
                            attempts: attempts + 1,
                        };
                    } else {
                        log::warn!("outfit: the Current Outfit folder could not be fetched");
                        self.stage = Stage::Done;
                    }
                }
            }
            Stage::FetchItems { since } => {
                if self.objects.iter().all(|id| inv.items.contains_key(id)) || now.duration_since(since) > FETCH_TIMEOUT {
                    self.stage = Stage::Settle;
                }
            }
            Stage::Settle => {
                let all_worn = self.objects.iter().all(|id| worn.contains(id));
                if !all_worn && !settled(now, self.ready_at.unwrap_or(now), self.last_arrival) {
                    return out;
                }
                self.attach_missing(inv, worn, &mut out);
                self.request_bake(&mut out);
                self.stage = Stage::Attaching {
                    since: now,
                    retried: false,
                };
            }
            Stage::Attaching { since, retried } => {
                if now.duration_since(since) < RETRY_AFTER {
                    return out;
                }
                let missing = self.objects.iter().any(|id| !worn.contains(id));
                if missing && !retried {
                    self.attach_missing(inv, worn, &mut out);
                    self.stage = Stage::Attaching { since: now, retried: true };
                } else {
                    log::info!("outfit: login restore done");
                    self.stage = Stage::Done;
                }
            }
        }
        out
    }

    /// AppearanceRequestResult: a failed bake names the version the server
    /// expected; ask again with it, a few times.
    pub fn bake_result(&mut self, success: bool, expected: Option<i32>) -> Vec<NetCommand> {
        let mut out = Vec::new();
        if success {
            self.bake_retries = 0;
            return out;
        }
        if let Some(v) = expected.filter(|v| *v >= 0)
            && self.bake_retries < 3
        {
            self.bake_retries += 1;
            self.cof_version = v;
            self.bake_requested = None;
            self.received_cof_version = self.received_cof_version.min(v - 1);
            self.request_bake(&mut out);
        }
        out
    }

    /// Wear `outfit` in place of the current one.
    pub fn wear(&mut self, inv: &mut Inventory, outfit: Uuid) -> Result<Vec<NetCommand>, String> {
        let cof = inv.find_typed(FT_CURRENT_OUTFIT).ok_or("no Current Outfit folder")?;
        self.cof = cof;
        let mut out = Vec::new();
        let folders = inv.want([outfit, cof]);
        if !folders.is_empty() || !inv.loaded.contains(&outfit) || !inv.loaded.contains(&cof) {
            if !folders.is_empty() {
                out.push(NetCommand::FetchInventory {
                    folders,
                    owner: self.agent,
                    library: false,
                });
            }
            self.wearing = Some((Uuid::nil(), outfit));
            return Ok(out);
        }
        match replace_plan(inv, cof, outfit) {
            Err(items) => {
                out.push(NetCommand::FetchItems { items, owner: self.agent });
                self.wearing = Some((Uuid::nil(), outfit));
            }
            Ok(links) => {
                let request = Uuid::new_v4();
                self.wearing = Some((request, outfit));
                out.push(NetCommand::UpdateOutfit {
                    request,
                    change: OutfitMutation {
                        folder: cof,
                        create: None,
                        links,
                        cof: None,
                    },
                });
            }
        }
        Ok(out)
    }

    /// The outfit to try wearing again once its inventory arrived.
    pub fn waiting_outfit(&self) -> Option<Uuid> {
        self.wearing.filter(|(r, _)| r.is_nil()).map(|(_, o)| o)
    }

    /// OutfitUpdated for our request: the new COF contents are applied by
    /// the caller first. Attach and detach the difference, then bake.
    pub fn outfit_updated(
        &mut self,
        inv: &Inventory,
        request: Uuid,
        result: &Result<Vec<FolderContents>, String>,
        worn: &HashSet<Uuid>,
    ) -> Result<Vec<NetCommand>, String> {
        if self.wearing.map(|(r, _)| r) != Some(request) {
            return Ok(Vec::new());
        }
        self.wearing = None;
        if let Err(e) = result {
            return Err(e.clone());
        }
        let mut out = Vec::new();
        self.objects = cof_objects(inv, self.cof);
        self.cof_version = inv.folders.get(&self.cof).map(|f| f.version).unwrap_or(self.cof_version);
        let detach: Vec<Uuid> = worn.iter().filter(|id| !self.objects.contains(id)).copied().collect();
        if !detach.is_empty() {
            out.push(NetCommand::DetachAttachments(detach));
        }
        self.attach_missing(inv, worn, &mut out);
        self.bake_requested = None;
        self.request_bake(&mut out);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aurora_net::inventory::InvFolder;

    fn folder(id: u128, parent: u128, name: &str, ty: i32) -> InvFolder {
        InvFolder {
            id: Uuid::from_u128(id),
            parent: Uuid::from_u128(parent),
            name: name.into(),
            type_default: ty,
            version: 4,
            favorite: false,
            favorite_known: false,
            thumbnail: Uuid::nil(),
            thumbnail_known: false,
        }
    }

    fn item(id: u128, parent: u128, asset_type: i32, flags: u32, asset: u128) -> InvItem {
        InvItem {
            id: Uuid::from_u128(id),
            parent: Uuid::from_u128(parent),
            name: format!("item {id}"),
            asset_type,
            inv_type: if asset_type == AT_OBJECT { INV_OBJECT } else { 18 },
            flags,
            asset_id: Uuid::from_u128(asset),
            ..Default::default()
        }
    }

    #[test]
    fn tui_replace_outfit_keeps_unreplaced_body_parts() {
        let mut inv = Inventory::new(
            Uuid::from_u128(1),
            vec![
                folder(1, 0, "My Inventory", 8),
                folder(2, 1, "Current Outfit", FT_CURRENT_OUTFIT),
                folder(3, 1, "My Outfits", FT_MY_OUTFITS),
                folder(4, 3, "Tavern", FT_OUTFIT),
            ],
        );
        inv.apply_items(&[
            // originals: shape (0), skin (1), new shape, a hat, the old hat
            item(10, 1, AT_BODYPART, 0, 900),
            item(11, 1, AT_BODYPART, 1, 901),
            item(12, 1, AT_BODYPART, 0, 902),
            item(13, 1, AT_OBJECT, 0, 903),
            item(14, 1, AT_OBJECT, 0, 904),
            // COF: old shape, skin, old hat
            item(20, 2, 24, 0, 10),
            item(21, 2, 24, 0, 11),
            item(22, 2, 24, 0, 14),
            // outfit: new shape and the hat
            item(30, 4, 24, 0, 12),
            item(31, 4, 24, 0, 13),
        ]);
        assert_eq!(saved_outfits(&inv), vec![(Uuid::from_u128(4), "Tavern".to_string())]);
        assert_eq!(cof_objects(&inv, Uuid::from_u128(2)), vec![Uuid::from_u128(14)]);
        let plan = replace_plan(&inv, Uuid::from_u128(2), Uuid::from_u128(4)).unwrap();
        let targets: Vec<u128> = plan.iter().map(|l| l.target.as_u128()).collect();
        assert_eq!(targets, vec![12, 13, 11, 4]);
        assert!(plan.last().unwrap().folder);
    }

    #[test]
    fn tui_restore_settles_before_attaching() {
        let t = Instant::now();
        assert!(!settled(t + Duration::from_secs(2), t, None));
        assert!(!settled(t + Duration::from_secs(6), t, None));
        assert!(settled(t + Duration::from_secs(13), t, None));
        assert!(!settled(t + Duration::from_secs(6), t, Some(t + Duration::from_secs(5))));
        assert!(settled(t + Duration::from_secs(31), t, Some(t + Duration::from_secs(30))));
    }
}
