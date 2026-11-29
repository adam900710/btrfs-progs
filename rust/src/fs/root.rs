//! Finding the root of a tree, see `btrfs_find_last_root()`.

use crate::disk::consts::limits;
use crate::disk::{Key, KeyType, RootItem, LEGACY_ROOT_ITEM_SIZE};
use zerocopy::{FromZeros, IntoBytes};

use crate::fs::error::{Error, Result};
use crate::fs::search::{path_item, prev_item, search_slot};
use crate::fs::{Fs, RootNode};

/// A root item that is shorter than the current one is a legacy one, the
/// fields it has not are zero.
fn parse_root_item(data: &[u8]) -> Result<RootItem> {
    if data.len() < LEGACY_ROOT_ITEM_SIZE {
        return Err(Error::Corrupt(format!(
            "root item is too small: {} < {LEGACY_ROOT_ITEM_SIZE}",
            data.len()
        )));
    }
    let len = data.len().min(size_of::<RootItem>());
    let mut item = RootItem::new_zeroed();
    item.as_mut_bytes()[..len].copy_from_slice(&data[..len]);
    Ok(item)
}

/// The root of the tree `objectid`, from its newest root item in the root
/// tree. `None` if there is no such tree.
pub fn find_root(fs: &Fs, objectid: u64) -> Result<Option<RootNode>> {
    let key = Key {
        objectid,
        r#type: KeyType::ROOT_ITEM,
        offset: u64::MAX,
    };
    let (mut path, _) = search_slot(fs, &fs.tree_root, &key)?;
    if !prev_item(fs, &mut path)? {
        return Ok(None);
    }
    let Some((found, data)) = path_item(&path)? else {
        return Ok(None);
    };
    if found.objectid != objectid || found.r#type != KeyType::ROOT_ITEM {
        return Ok(None);
    }

    let item = parse_root_item(data)?;
    if usize::from(item.level) >= limits::MAX_LEVEL {
        return Err(Error::Corrupt(format!(
            "root item of tree {objectid} has a level too big: {}",
            item.level
        )));
    }
    Ok(Some(RootNode {
        bytenr: item.bytenr.get(),
        level: item.level,
        generation: item.generation.get(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::testutil::*;

    const ROOT_LEAF: u64 = 0x120000;

    fn root_item(bytenr: u64, level: u8, generation: u64) -> Vec<u8> {
        let mut item = RootItem::new_zeroed();
        item.bytenr = bytenr.into();
        item.level = level;
        item.generation = generation.into();
        item.as_bytes().to_vec()
    }

    fn root_key(objectid: u64, offset: u64) -> crate::disk::DiskKey {
        key(objectid, KeyType::ROOT_ITEM, offset)
    }

    fn node(bytenr: u64, level: u8, generation: u64) -> Option<RootNode> {
        Some(RootNode {
            bytenr,
            level,
            generation,
        })
    }

    #[test]
    fn newest_root_item_wins() {
        let legacy = root_item(0xccc000, 2, 9)[..LEGACY_ROOT_ITEM_SIZE].to_vec();
        let items = [
            (root_key(5, 0), root_item(0xaaa000, 1, 3)),
            (root_key(5, 4), root_item(0xbbb000, 0, 7)),
            (root_key(256, 0), legacy),
            (root_key(400, 0), vec![0; 100]),
            (root_key(401, 0), root_item(0xddd000, 9, 1)),
        ];
        let image = device_image((ROOT_LEAF, 0), &[(ROOT_LEAF, leaf(ROOT_LEAF, 6, &items))]);
        let device = TestDevice::new("find-root", &image);
        let fs = Fs::open(&device.0, &[]).unwrap();

        assert_eq!(find_root(&fs, 5).unwrap(), node(0xbbb000, 0, 7));
        assert_eq!(find_root(&fs, 256).unwrap(), node(0xccc000, 2, 9));

        // No such tree: before the first one, between two, and after the last
        assert_eq!(find_root(&fs, 1).unwrap(), None);
        assert_eq!(find_root(&fs, 7).unwrap(), None);
        assert_eq!(find_root(&fs, 500).unwrap(), None);

        // Root items that are too small, or have a level that is too big
        assert!(find_root(&fs, 400).is_err());
        assert!(find_root(&fs, 401).is_err());
    }
}
