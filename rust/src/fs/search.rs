//! Searching a tree, see `btrfs_search_slot()` and `btrfs_next_item()`.

use crate::disk::block::{self, item_data, View};
use crate::disk::Key;

use crate::fs::error::{Error, Result};
use crate::fs::tree_block::{read_tree_block, Check};
use crate::fs::{Fs, RootNode};

/// A block of the path, and the slot taken in it.
pub struct PathEntry {
    pub bytenr: u64,
    pub buf: Vec<u8>,
    pub slot: usize,
}

/// The blocks from a leaf up to the root node, `levels[0]` is the leaf. It
/// owns the blocks, so it stays valid until it is dropped.
pub struct Path {
    pub levels: Vec<PathEntry>,
}

fn view(entry: &PathEntry) -> Result<View<'_>> {
    block::parse_block(&entry.buf)
        .map_err(|e| Error::Corrupt(format!("bad tree block {}, {e}", entry.bytenr)))
}

fn nritems(entry: &PathEntry) -> Result<usize> {
    Ok(match view(entry)? {
        View::Node { ptrs, .. } => ptrs.len(),
        View::Leaf { items, .. } => items.len(),
    })
}

/// Find `key` in the tree with the root node `root`. This is the read only
/// part of `btrfs_search_slot()`.
///
/// Returns the path to the leaf, and if the key was found. If not, the slot is
/// where the key would be inserted: the first item that is larger, which is
/// past the last item of the leaf if there is none in the leaf.
pub fn search_slot(fs: &Fs, root: &RootNode, key: &Key) -> Result<(Path, bool)> {
    let mut levels = Vec::new();
    let mut bytenr = root.bytenr;
    let mut check = Check {
        level: Some(root.level),
        generation: Some(root.generation),
    };

    loop {
        let buf = read_tree_block(fs, bytenr, &check)?;
        let entry = PathEntry {
            bytenr,
            buf,
            slot: 0,
        };

        let (slot, exact, child) = match view(&entry)? {
            View::Node { header, ptrs } => {
                // The last pointer that is not past the key
                let slot = ptrs
                    .partition_point(|ptr| Key::from(&ptr.key) <= *key)
                    .saturating_sub(1);
                let Some(ptr) = ptrs.get(slot) else {
                    return Err(Error::Corrupt(format!(
                        "bad tree block {bytenr}, the node is empty"
                    )));
                };
                let child = Check {
                    level: Some(header.level - 1),
                    generation: Some(ptr.generation.get()),
                };
                (slot, false, Some((ptr.blockptr.get(), child)))
            }
            View::Leaf { items, .. } => {
                // The first item that is not before the key
                let slot = items.partition_point(|item| Key::from(&item.key) < *key);
                let exact = match items.get(slot) {
                    Some(item) => Key::from(&item.key) == *key,
                    None => false,
                };
                (slot, exact, None)
            }
        };

        levels.push(PathEntry { slot, ..entry });
        match child {
            Some((child_bytenr, child_check)) => {
                bytenr = child_bytenr;
                check = child_check;
            }
            None => {
                levels.reverse();
                return Ok((Path { levels }, exact));
            }
        }
    }
}

/// The item that the path points at, `None` if the slot is past the last item
/// of the leaf. The data is in the path.
pub fn path_item(path: &Path) -> Result<Option<(Key, &[u8])>> {
    let entry = &path.levels[0];
    let View::Leaf { items, data, .. } = view(entry)? else {
        return Err(Error::Corrupt(format!(
            "bad tree block {}, the path does not end in a leaf",
            entry.bytenr
        )));
    };
    let Some(item) = items.get(entry.slot) else {
        return Ok(None);
    };
    let data = item_data(data, item)
        .map_err(|e| Error::Corrupt(format!("bad tree block {}, {e}", entry.bytenr)))?;
    Ok(Some((Key::from(&item.key), data)))
}

/// Read the child that the node at `level` of the path points at, and make it
/// the entry of the level below. Its slot is the first one, or past the last
/// one if `last_slot`.
fn read_child(fs: &Fs, path: &mut Path, level: usize, last_slot: bool) -> Result<()> {
    let entry = &path.levels[level];
    let View::Node { header, ptrs } = view(entry)? else {
        return Err(Error::Corrupt(format!(
            "bad tree block {}, expected a node",
            entry.bytenr
        )));
    };
    let Some(ptr) = ptrs.get(entry.slot) else {
        return Err(Error::Corrupt(format!(
            "bad tree block {}, slot {} is out of the node",
            entry.bytenr, entry.slot
        )));
    };

    let bytenr = ptr.blockptr.get();
    let check = Check {
        level: Some(header.level - 1),
        generation: Some(ptr.generation.get()),
    };
    let buf = read_tree_block(fs, bytenr, &check)?;
    path.levels[level - 1] = PathEntry {
        bytenr,
        buf,
        slot: 0,
    };

    // The slot of the child, the first one or the last one
    let child = &mut path.levels[level - 1];
    let count = nritems(child)?;
    if last_slot {
        child.slot = if level > 1 {
            count.saturating_sub(1)
        } else {
            count
        };
    }
    Ok(())
}

/// Go to the first item of the next leaf. `false` if there is none.
fn next_leaf(fs: &Fs, path: &mut Path) -> Result<bool> {
    // Up to the first node that has a pointer after the one taken
    let mut level = 1;
    while level < path.levels.len() {
        if path.levels[level].slot + 1 < nritems(&path.levels[level])? {
            path.levels[level].slot += 1;
            break;
        }
        level += 1;
    }
    if level == path.levels.len() {
        return Ok(false);
    }

    // And down along the first pointers
    while level > 0 {
        read_child(fs, path, level, false)?;
        level -= 1;
    }
    Ok(true)
}

/// Go to the last item of the previous leaf, with the slot past the last item
/// of it. `false` if there is none.
fn prev_leaf(fs: &Fs, path: &mut Path) -> Result<bool> {
    let mut level = 1;
    while level < path.levels.len() {
        if path.levels[level].slot > 0 {
            path.levels[level].slot -= 1;
            break;
        }
        level += 1;
    }
    if level == path.levels.len() {
        return Ok(false);
    }

    while level > 0 {
        read_child(fs, path, level, true)?;
        level -= 1;
    }
    Ok(true)
}

/// Go to the next item, maybe in the next leaf, like `btrfs_next_item()`.
/// `false` if there is no more item.
pub fn next_item(fs: &Fs, path: &mut Path) -> Result<bool> {
    path.levels[0].slot += 1;
    // A leaf may have no items
    while path.levels[0].slot >= nritems(&path.levels[0])? {
        if !next_leaf(fs, path)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Go to the previous item, maybe in the previous leaf, like
/// `btrfs_previous_item()`. `false` if there is no more item.
pub fn prev_item(fs: &Fs, path: &mut Path) -> Result<bool> {
    loop {
        let slot = path.levels[0].slot.min(nritems(&path.levels[0])?);
        if slot > 0 {
            path.levels[0].slot = slot - 1;
            return Ok(true);
        }
        if !prev_leaf(fs, path)? {
            return Ok(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::{DiskKey, KeyType};
    use crate::fs::testutil::*;

    const NODE: u64 = 0x130000;
    const LEAF1: u64 = 0x140000;
    const LEAF2: u64 = 0x150000;

    fn search_key(offset: u64) -> Key {
        Key {
            objectid: 300,
            r#type: KeyType::INODE_ITEM,
            offset,
        }
    }

    fn item(offset: u64) -> (DiskKey, Vec<u8>) {
        (key(300, KeyType::INODE_ITEM, offset), vec![offset as u8; 8])
    }

    /// A tree of two levels: a node, and the leaves with the offsets 10 and
    /// 20, and 30 and 40.
    fn open_tree(name: &str, leaf2: Vec<u8>) -> (TestDevice, Fs, RootNode) {
        let blocks = [
            (
                NODE,
                node(
                    NODE,
                    1,
                    6,
                    &[
                        (key(300, KeyType::INODE_ITEM, 10), LEAF1, 6),
                        (key(300, KeyType::INODE_ITEM, 30), LEAF2, 6),
                    ],
                ),
            ),
            (LEAF1, leaf(LEAF1, 6, &[item(10), item(20)])),
            (LEAF2, leaf2),
        ];
        let device = TestDevice::new(name, &device_image((0x120000, 0), &blocks));
        let fs = Fs::open(&device.0, &[]).unwrap();
        let root = RootNode {
            bytenr: NODE,
            level: 1,
            generation: 6,
        };
        (device, fs, root)
    }

    fn good_leaf2() -> Vec<u8> {
        leaf(LEAF2, 6, &[item(30), item(40)])
    }

    /// The offset of the key that the path points at
    fn offset_at(path: &Path) -> Option<u64> {
        path_item(path).unwrap().map(|(key, _)| key.offset)
    }

    #[test]
    fn found_and_not_found() {
        let (_device, fs, root) = open_tree("search-found", good_leaf2());

        let (path, exact) = search_slot(&fs, &root, &search_key(40)).unwrap();
        assert!(exact);
        assert_eq!(path.levels.len(), 2);
        let (key, data) = path_item(&path).unwrap().unwrap();
        assert_eq!(key, search_key(40));
        assert_eq!(data, [40u8; 8]);

        // Between two leaves: the slot is past the end of the first one
        let (mut path, exact) = search_slot(&fs, &root, &search_key(25)).unwrap();
        assert!(!exact);
        assert_eq!(offset_at(&path), None);
        assert!(next_item(&fs, &mut path).unwrap());
        assert_eq!(offset_at(&path), Some(30));

        // Before the first item, and after the last one
        let (mut path, exact) = search_slot(&fs, &root, &search_key(5)).unwrap();
        assert!(!exact);
        assert_eq!(offset_at(&path), Some(10));
        assert!(!prev_item(&fs, &mut path).unwrap());

        let (mut path, exact) = search_slot(&fs, &root, &search_key(50)).unwrap();
        assert!(!exact);
        assert_eq!(offset_at(&path), None);
        assert!(!next_item(&fs, &mut path).unwrap());
        let (mut path, _) = search_slot(&fs, &root, &search_key(50)).unwrap();
        assert!(prev_item(&fs, &mut path).unwrap());
        assert_eq!(offset_at(&path), Some(40));
    }

    #[test]
    fn walk_in_both_directions() {
        let (_device, fs, root) = open_tree("search-walk", good_leaf2());

        let (mut path, _) = search_slot(&fs, &root, &search_key(0)).unwrap();
        let mut offsets = Vec::new();
        while let Some(offset) = offset_at(&path) {
            offsets.push(offset);
            if !next_item(&fs, &mut path).unwrap() {
                break;
            }
        }
        assert_eq!(offsets, [10, 20, 30, 40]);

        // Start past the last item, and step back to each of them
        let (mut path, _) = search_slot(&fs, &root, &search_key(u64::MAX)).unwrap();
        let mut offsets = Vec::new();
        while prev_item(&fs, &mut path).unwrap() {
            offsets.push(offset_at(&path).unwrap());
        }
        assert_eq!(offsets, [40, 30, 20, 10]);
    }

    #[test]
    fn a_damaged_block_is_an_error() {
        let mut damaged = good_leaf2();
        damaged[200] ^= 1;
        let (_device, fs, root) = open_tree("search-damaged", damaged);

        // The first leaf is still good
        assert!(search_slot(&fs, &root, &search_key(10)).is_ok());
        assert!(search_slot(&fs, &root, &search_key(40)).is_err());
    }
}
