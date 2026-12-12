// Original copyright notices of the code this file ports or follows, from the
// Second Life viewer and Firestorm sources (indra/):
//   [Firestorm] newview/llaisapi.cpp, newview/llfolderviewmodelinventory.cpp,
//   newview/llinventorymodel.cpp, newview/llinventorymodel.h,
//   newview/llinventorymodelbackgroundfetch.cpp,
//   newview/llinventorymodelbackgroundfetch.h,
//   newview/llpanelmaininventory.cpp, newview/llpanelmaininventory.h,
//   newview/llviewerinventory.cpp
//     Copyright (C) 2010-2026, Linden Research, Inc.
//     originally LGPL 2.1 only
//   [Firestorm] llcommon/llstring.h
//     Copyright (C) 2010, Linden Research, Inc.
//     originally LGPL 2.1 only
// Firestorm's changes to these sources: Copyright (C) The Phoenix Firestorm
// Project, Inc. Translated to Rust and modified by the Aurora Viewer
// contributors from October 2026 on (dates in the Git history). LGPL 2.1 code
// is distributed here under GPL-3.0-or-later.
// See NOTICE.md.

//! Desktop Aurora's inventory cache payload and sealed disk I/O. Desktop
//! snapshots can seed the TUI; its partial snapshots have a separate suffix,
//! so simultaneous clients cannot overwrite the desktop's richer cache.

use super::{InvFolder, InvItem, Inventory};
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[path = "../../../aurora-viewer/src/natural_order.rs"]
#[allow(dead_code)]
mod natural_order;

struct Folder {
    info: InvFolder,
}

include!(concat!(env!("OUT_DIR"), "/desktop_inventory_cache.rs"));

pub(super) struct Pending {
    pub path: PathBuf,
    pub reader: Option<crossbeam_channel::Receiver<Vec<CachedInventory>>>,
    pub started: std::time::Instant,
}

pub(super) fn path(root: &Path, agent: Uuid, grid: &str) -> PathBuf {
    let id = Uuid::from_bytes(md5::compute(format!("{agent}/{grid}")).0);
    crate::cache::path(root, "inventory", &id, "tui.inv")
}

pub(super) fn load(path: PathBuf, desktop: PathBuf) -> Pending {
    let (tx, rx) = crossbeam_channel::bounded(1);
    let file = path.clone();
    if let Err(error) = std::thread::Builder::new().name("tui-inventory-read".into()).spawn(move || {
        let mut caches = Vec::new();
        for path in [&file, &desktop] {
            match read(path) {
                Ok(Some(cache)) => caches.push(cache),
                Err(error) if error.kind() != io::ErrorKind::NotFound => {
                    log::warn!("inventory cache ignored: {error}");
                }
                _ => {}
            }
        }
        let _ = tx.send(caches);
    }) {
        log::warn!("inventory cache reader unavailable: {error}");
    }
    Pending {
        path,
        reader: Some(rx),
        started: std::time::Instant::now(),
    }
}

fn read(path: &Path) -> io::Result<Option<CachedInventory>> {
    const LIMIT: u64 = 64 * 1024 * 1024;
    if crate::cache::size(path).is_some_and(|size| size > LIMIT + 1024 * 1024) {
        return Err(io::Error::other("inventory cache exceeds its size limit"));
    }
    let bytes = crate::cache::read_touch(path)?;
    Ok(decode_cache(bytes))
}

pub(super) fn apply(inv: &mut Inventory, cache: CachedInventory) -> usize {
    // Desktop Inventory::apply_cache: the login skeleton is authoritative;
    // live replies and pending reads always take precedence over disk.
    let touched: HashSet<_> = inv.items.values().map(|item| item.parent).collect();
    let mut restored = 0;
    for folder in cache.folders {
        let Some(current) = inv.folders.get_mut(&folder.id) else { continue };
        if current.version < 0
            || current.version != folder.version
            || inv.loaded.contains(&folder.id)
            || inv.pending.contains(&folder.id)
            || touched.contains(&folder.id)
        {
            continue;
        }
        current.favorite = folder.favorite;
        current.favorite_known = true;
        current.thumbnail = folder.thumbnail;
        for mut item in folder.items {
            calling_card_target(&mut item);
            inv.items.entry(item.id).or_insert(item);
        }
        inv.loaded.insert(folder.id);
        restored += 1;
    }
    restored
}

fn encode(inv: &Inventory) -> Option<Vec<u8>> {
    use aurora_llsd::binary::{Count, Writer};
    let folders: Vec<_> = inv
        .folders
        .values()
        .filter(|f| f.version >= 0 && inv.loaded.contains(&f.id) && inv.descends_from_root(f.id))
        .map(|info| Folder { info: info.clone() })
        .collect();
    if folders.is_empty() {
        return None;
    }
    let ids: HashSet<_> = folders.iter().map(|f| f.info.id).collect();
    let items: Vec<_> = inv.items.values().filter(|item| ids.contains(&item.parent)).collect();
    let folders: Vec<_> = folders.iter().collect();
    let mut count = Writer::new(Count::default());
    write_cache(&mut count, &folders, &items);
    let size = count.into_inner().0;
    if size > 64 * 1024 * 1024 {
        log::warn!("inventory cache not saved: snapshot exceeds its size limit");
        return None;
    }
    let mut bytes = Vec::new();
    if bytes.try_reserve_exact(size).is_err() {
        log::warn!("inventory cache not saved: insufficient memory");
        return None;
    }
    let mut writer = Writer::new(bytes);
    write_cache(&mut writer, &folders, &items);
    Some(writer.into_inner())
}

pub(super) fn save(inv: Inventory, path: PathBuf) -> crossbeam_channel::Receiver<()> {
    let (tx, rx) = crossbeam_channel::bounded(1);
    if let Err(error) = std::thread::Builder::new().name("tui-inventory-save".into()).spawn(move || {
        let saved = (|| {
            let Some(bytes) = encode(&inv) else { return Ok(()) };
            if let Some(parent) = path.parent() {
                let mut builder = std::fs::DirBuilder::new();
                builder.recursive(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::DirBuilderExt;
                    builder.mode(0o700);
                }
                builder.create(parent)?;
            }
            crate::cache::write_streamed(&path, &bytes)
        })();
        if let Err(error) = saved {
            log::warn!("inventory cache not saved: {error}");
        }
        let _ = tx.send(());
    }) {
        log::warn!("inventory cache saver unavailable: {error}");
    }
    rx
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn inventory() -> Inventory {
        let folders = [("Inventory", 1, 0), ("Outfits", 2, 1)].map(|(name, id, parent)| InvFolder {
            id: Uuid::from_u128(id),
            parent: Uuid::from_u128(parent),
            name: name.into(),
            type_default: 8,
            version: 3,
            favorite: true,
            favorite_known: true,
            thumbnail: Uuid::from_u128(4),
            thumbnail_known: true,
        });
        Inventory::new(Uuid::from_u128(1), folders.to_vec())
    }

    fn populated() -> Inventory {
        let mut inv = inventory();
        inv.loaded.insert(Uuid::from_u128(2));
        inv.apply_items(&[InvItem {
            id: Uuid::from_u128(10),
            parent: Uuid::from_u128(2),
            name: "Synthetic item".into(),
            desc: "Metadata, not asset contents".into(),
            asset_id: Uuid::from_u128(11),
            owner: Uuid::from_u128(12),
            creator: Uuid::from_u128(13),
            base_mask: 0x7fff_ffff,
            owner_mask: 0x4000,
            next_owner_mask: 0x8000,
            group_mask: 0x2000,
            everyone_mask: 0x4000,
            group_id: Uuid::from_u128(14),
            group_owned: true,
            favorite_known: true,
            ..Default::default()
        }]);
        inv
    }

    fn finish_read(inv: &mut Inventory) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !inv.poll_cache() {
            assert!(Instant::now() < deadline, "cache worker did not answer");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn tui_inventory_cache_reads_desktop_and_preserves_its_snapshot() {
        let root = std::env::temp_dir().join(format!("aurora-inventory-{}", Uuid::new_v4()));
        std::fs::create_dir_all(root.join("inventory")).unwrap();
        let agent = Uuid::from_u128(20);
        let source = populated();
        let bytes = encode(&source).unwrap();
        let desktop = crate::cache::path(&root, "inventory", &agent, "inv");
        crate::cache::write(&desktop, &bytes).unwrap();
        let mut cold = inventory();
        let file = cold.start_cache(&root, agent, "grid-a");
        assert!(cold.want([Uuid::from_u128(2)]).is_empty());
        finish_read(&mut cold);
        assert!(
            cold.want([Uuid::from_u128(2)]).is_empty(),
            "unchanged folder needs no network fetch"
        );
        assert_eq!(
            format!("{:?}", cold.items[&Uuid::from_u128(10)]),
            format!("{:?}", source.items[&Uuid::from_u128(10)]),
            "upstream serialization must preserve all item and permission metadata"
        );
        cold.save_cache().unwrap().recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(
            crate::cache::read(&desktop).unwrap(),
            bytes,
            "the TUI never overwrites the desktop snapshot"
        );
        let mut reopened = inventory();
        assert_eq!(reopened.start_cache(&root, agent, "grid-a"), file);
        finish_read(&mut reopened);
        assert!(reopened.loaded.contains(&Uuid::from_u128(2)));
        assert_ne!(path(&root, agent, "grid-b"), file);
        assert_ne!(path(&root, Uuid::from_u128(21), "grid-a"), file);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn tui_inventory_cache_respects_skeleton_versions_and_live_updates() {
        let source = populated();
        let folder = Uuid::from_u128(2);
        let mut changed = inventory();
        changed.folders.get_mut(&folder).unwrap().version += 1;
        assert_eq!(apply(&mut changed, decode_cache(encode(&source).unwrap()).unwrap()), 0);
        assert_eq!(changed.want([folder]), [folder]);
        let mut deleted = inventory();
        deleted.folders.remove(&folder);
        assert_eq!(apply(&mut deleted, decode_cache(encode(&source).unwrap()).unwrap()), 0);
        let mut live = inventory();
        let mut item = source.items[&Uuid::from_u128(10)].clone();
        item.name = "New server reply".into();
        live.apply_items(&[item]);
        assert_eq!(apply(&mut live, decode_cache(encode(&source).unwrap()).unwrap()), 0);
        assert_eq!(live.items[&Uuid::from_u128(10)].name, "New server reply");
        let mut restored = inventory();
        assert_eq!(apply(&mut restored, decode_cache(encode(&source).unwrap()).unwrap()), 1);
        let mut update = restored.folders[&folder].clone();
        update.version += 1;
        restored.apply_folders(&[update]);
        assert_eq!(
            restored.want([folder]),
            [folder],
            "a live version change invalidates cached contents"
        );
        assert!(decode_cache(b"damaged cache".to_vec()).is_none());
    }

    #[test]
    fn tui_inventory_cache_timeout_releases_held_requests_and_early_exit_keeps_cache() {
        let mut inv = inventory();
        let (sender, reader) = crossbeam_channel::bounded(1);
        inv.cache = Some(Pending {
            path: PathBuf::from("unused-synthetic-cache"),
            reader: Some(reader),
            started: Instant::now(),
        });
        assert!(inv.want([Uuid::from_u128(2)]).is_empty());
        inv.cache.as_mut().unwrap().started -= Duration::from_secs(11);
        assert!(inv.poll_cache());
        assert_eq!(inv.want([]), [Uuid::from_u128(2)]);
        drop(sender);
        let (_, reader) = crossbeam_channel::bounded(1);
        inv.cache.as_mut().unwrap().reader = Some(reader);
        assert!(
            inv.save_cache().is_none(),
            "an incomplete cache read must not be overwritten on exit"
        );
    }
}
