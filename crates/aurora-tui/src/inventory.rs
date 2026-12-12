//! The part of the agent's inventory the sidekick needs: the folder tree of
//! the login skeleton, and the contents of the folders it actually opens
//! (Current Outfit, My Outfits, the AO, landmarks, notecards). Fetched metadata
//! is cached with desktop Aurora's serialization and skeleton-version checks.

mod cache;

use aurora_net::inventory::{FolderContents, InvFolder, InvItem};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// LLFolderType numbers used here.
pub const FT_LANDMARK: i32 = 3;
pub const FT_CURRENT_OUTFIT: i32 = 46;
pub const FT_OUTFIT: i32 = 47;
pub const FT_MY_OUTFITS: i32 = 48;
/// LLAssetType numbers used here.
pub const AT_LANDMARK: i32 = 3;
pub const AT_NOTECARD: i32 = 7;
pub const AT_CATEGORY: i32 = 8;
pub const AT_ANIMATION: i32 = 20;
pub const AT_LINK: i32 = 24;
pub const AT_LINK_FOLDER: i32 = 25;

#[derive(Default)]
pub struct Inventory {
    pub root: Uuid,
    pub folders: HashMap<Uuid, InvFolder>,
    pub items: HashMap<Uuid, InvItem>,
    /// Folders whose contents arrived at least once.
    pub loaded: HashSet<Uuid>,
    /// Folders asked for and not answered yet.
    pub pending: HashSet<Uuid>,
    /// Failed reads wait for a new region's capabilities or a reconnect.
    pub failed: HashSet<Uuid>,
    cache: Option<cache::Pending>,
    held: HashSet<Uuid>,
}

impl Inventory {
    pub fn new(root: Uuid, skeleton: Vec<InvFolder>) -> Self {
        let mut inv = Inventory {
            root,
            ..Default::default()
        };
        for f in skeleton {
            inv.folders.insert(f.id, f);
        }
        inv
    }

    pub fn apply_contents(&mut self, contents: &[FolderContents]) {
        for c in contents {
            self.pending.remove(&c.folder_id);
            self.failed.remove(&c.folder_id);
            self.loaded.insert(c.folder_id);
            if let Some(f) = self.folders.get_mut(&c.folder_id) {
                f.version = c.version;
            }
            // A folder's listing replaces what we knew of its direct items.
            self.items
                .retain(|_, it| it.parent != c.folder_id || c.items.iter().any(|n| n.id == it.id));
            for f in &c.folders {
                self.folders.insert(f.id, f.clone());
            }
            for it in &c.items {
                self.items.insert(it.id, it.clone());
            }
        }
    }

    pub fn apply_items(&mut self, items: &[InvItem]) {
        for it in items {
            self.items.insert(it.id, it.clone());
        }
    }

    pub fn apply_folders(&mut self, folders: &[InvFolder]) {
        for f in folders {
            if self.folders.get(&f.id).is_some_and(|old| old.version != f.version) {
                self.loaded.remove(&f.id);
            }
            self.folders.insert(f.id, f.clone());
        }
    }

    pub fn start_cache(&mut self, root: &std::path::Path, agent: Uuid, grid: &str) -> std::path::PathBuf {
        let path = cache::path(root, agent, grid);
        self.cache = Some(cache::load(path.clone(), crate::cache::path(root, "inventory", &agent, "inv")));
        path
    }

    pub fn poll_cache(&mut self) -> bool {
        let Some(pending) = &mut self.cache else { return false };
        let Some(reader) = &pending.reader else { return false };
        let cached = match reader.try_recv() {
            Ok(cached) => cached,
            Err(crossbeam_channel::TryRecvError::Empty) if pending.started.elapsed() < std::time::Duration::from_secs(10) => return false,
            Err(crossbeam_channel::TryRecvError::Empty) => {
                log::warn!("inventory cache read timed out; fetching from the server");
                Vec::new()
            }
            Err(crossbeam_channel::TryRecvError::Disconnected) => Vec::new(),
        };
        pending.reader = None;
        let folders: usize = cached.into_iter().map(|cached| cache::apply(self, cached)).sum();
        log::info!("inventory cache: {folders} folders restored");
        true
    }

    pub fn save_cache(mut self) -> Option<crossbeam_channel::Receiver<()>> {
        let pending = self.cache.take()?;
        // A logout before the read completes must not replace a richer cache
        // with the still-empty login skeleton.
        if pending.reader.is_some() {
            return None;
        }

        Some(cache::save(self, pending.path))
    }

    pub fn cache_root() -> std::path::PathBuf {
        crate::desktop_paths::inventory_store()
    }

    pub fn find_typed(&self, type_default: i32) -> Option<Uuid> {
        self.folders
            .values()
            .filter(|f| f.type_default == type_default && self.descends_from_root(f.id))
            .map(|f| f.id)
            .min()
    }

    fn descends_from_root(&self, mut id: Uuid) -> bool {
        for _ in 0..64 {
            if id == self.root {
                return true;
            }
            match self.folders.get(&id) {
                Some(f) => id = f.parent,
                None => return false,
            }
        }
        false
    }

    pub fn subfolders(&self, parent: Uuid) -> Vec<&InvFolder> {
        let mut v: Vec<_> = self.folders.values().filter(|f| f.parent == parent).collect();
        v.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.id.cmp(&b.id)));
        v
    }

    pub fn child(&self, parent: Uuid, name: &str) -> Option<Uuid> {
        self.folders
            .values()
            .filter(|f| f.parent == parent && f.name == name)
            .map(|f| f.id)
            .min()
    }

    pub fn items_in(&self, folder: Uuid) -> Vec<&InvItem> {
        let mut v: Vec<_> = self.items.values().filter(|i| i.parent == folder).collect();
        v.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.id.cmp(&b.id)));
        v
    }

    /// Follows a link to its original (LLViewerInventoryItem::getLinkedItem).
    pub fn original(&self, id: Uuid) -> Option<&InvItem> {
        let it = self.items.get(&id)?;
        if it.asset_type == AT_LINK {
            self.items.get(&it.asset_id)
        } else {
            Some(it)
        }
    }

    /// Unloaded folders not already pending or failed; marks them asked.
    pub fn want(&mut self, ids: impl IntoIterator<Item = Uuid>) -> Vec<Uuid> {
        if self.cache.as_ref().is_some_and(|cache| cache.reader.is_some()) {
            self.held.extend(ids);
            return Vec::new();
        }
        std::mem::take(&mut self.held)
            .into_iter()
            .chain(ids)
            .filter(|id| !self.loaded.contains(id) && !self.failed.contains(id) && self.pending.insert(*id))
            .collect()
    }

    pub fn fetch_failed(&mut self, ids: &[Uuid]) -> bool {
        let mut changed = false;
        for id in ids {
            self.pending.remove(id);
            changed |= self.failed.insert(*id);
        }
        changed
    }

    /// Every item of `folder` and of its subfolders, as far as they are loaded.
    pub fn walk_items(&self, folder: Uuid, out: &mut Vec<Uuid>) {
        let mut stack = vec![folder];
        let mut seen = HashSet::new();
        while let Some(f) = stack.pop() {
            if !seen.insert(f) {
                continue;
            }
            out.extend(self.items.values().filter(|i| i.parent == f).map(|i| i.id));
            stack.extend(self.folders.values().filter(|c| c.parent == f).map(|c| c.id));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(id: u128, parent: u128, name: &str, ty: i32) -> InvFolder {
        InvFolder {
            id: Uuid::from_u128(id),
            parent: Uuid::from_u128(parent),
            name: name.into(),
            type_default: ty,
            version: 1,
            favorite: false,
            favorite_known: false,
            thumbnail: Uuid::nil(),
            thumbnail_known: false,
        }
    }

    #[test]
    fn tui_inventory_typed_folder_and_links() {
        let mut inv = Inventory::new(
            Uuid::from_u128(1),
            vec![folder(1, 0, "My Inventory", 8), folder(2, 1, "Current Outfit", 46)],
        );
        inv.folders.insert(Uuid::from_u128(9), folder(9, 99, "Library COF", 46));
        assert_eq!(inv.find_typed(FT_CURRENT_OUTFIT), Some(Uuid::from_u128(2)));
        let original = InvItem {
            id: Uuid::from_u128(10),
            parent: Uuid::from_u128(1),
            asset_type: AT_ANIMATION,
            ..Default::default()
        };
        let link = InvItem {
            id: Uuid::from_u128(11),
            parent: Uuid::from_u128(2),
            asset_type: AT_LINK,
            asset_id: original.id,
            ..Default::default()
        };
        inv.apply_items(&[original, link]);
        assert_eq!(inv.original(Uuid::from_u128(11)).map(|i| i.id), Some(Uuid::from_u128(10)));
        assert_eq!(inv.want([Uuid::from_u128(2)]), vec![Uuid::from_u128(2)]);
        assert!(inv.want([Uuid::from_u128(2)]).is_empty());
    }
}
