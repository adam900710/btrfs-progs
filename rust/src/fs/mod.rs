//! Reading a btrfs filesystem, on top of [`crate::disk`].
//!
//! [`Fs::open()`] is what `open_ctree()` is in the C code.

pub mod chunk;
pub mod device;
pub mod error;
pub mod root;
pub mod search;
pub mod superblock;
#[cfg(test)]
mod testutil;
pub mod tree_block;

pub use error::{Error, Result};

use std::path::{Path, PathBuf};

use crate::disk::block::{self, item_data, View};
use crate::disk::consts::{incompat, objectid, super_offset};
use crate::disk::{Key, KeyType, SuperBlock};

use crate::fs::chunk::{parse_chunk, read_sys_array, ChunkMap};
use crate::fs::device::{open_device, Device};
use crate::fs::superblock::check_compatibility;
use crate::fs::tree_block::{read_tree_block, Check};

/// Where the root node of a tree is, and what it must be like.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RootNode {
    pub bytenr: u64,
    pub level: u8,
    pub generation: u64,
}

/// An opened filesystem, with its devices, the mapping of the logical
/// addresses, and the superblock.
pub struct Fs {
    pub superblock: Box<SuperBlock>,
    pub devices: Vec<Device>,
    pub chunks: ChunkMap,
    pub sectorsize: u32,
    pub nodesize: u32,
    pub csum_type: u16,
    pub csum_size: usize,
    /// The fsid in the header of the tree blocks, which is the metadata uuid
    /// if the filesystem has one.
    pub metadata_fsid: [u8; 16],
    pub tree_root: RootNode,
    pub chunk_root: RootNode,
}

impl Fs {
    /// Open the filesystem of `device`, with the primary superblock of it.
    /// `other_devices` are the other devices of the filesystem, which are
    /// needed to read from the chunks stored on them.
    ///
    /// This sets up the devices and reads the chunk tree. The other trees are
    /// not looked at.
    pub fn open(device: &Path, other_devices: &[PathBuf]) -> Result<Fs> {
        let sb_bytenr = super_offset(0);
        let (first, superblock) = open_device(device, sb_bytenr)?;
        check_compatibility(&superblock)?;

        let mut devices = vec![first];
        for path in other_devices {
            let (other, sb) = open_device(path, sb_bytenr)?;
            if sb.fsid != superblock.fsid || sb.metadata_uuid != superblock.metadata_uuid {
                return Err(Error::Corrupt(format!(
                    "{}: the device belongs to another filesystem",
                    path.display()
                )));
            }
            if let Some(used) = devices.iter().find(|d| d.devid == other.devid) {
                return Err(Error::Corrupt(format!(
                    "{}: devid {} is the one of {} as well",
                    path.display(),
                    other.devid,
                    used.path.display()
                )));
            }
            devices.push(other);
        }

        let sectorsize = superblock.sectorsize.get();
        let csum_type = superblock.csum_type.get();
        let csum_size = crate::disk::csum::info(csum_type).map_or(0, |info| info.size);
        let metadata_fsid = if superblock.incompat_flags.get() & incompat::METADATA_UUID != 0 {
            superblock.metadata_uuid
        } else {
            superblock.fsid
        };
        let mixed = superblock.incompat_flags.get() & incompat::MIXED_GROUPS != 0;

        let chunks = read_sys_array(&superblock, sectorsize, mixed)?;
        let tree_root = RootNode {
            bytenr: superblock.root.get(),
            level: superblock.root_level,
            generation: superblock.generation.get(),
        };
        let chunk_root = RootNode {
            bytenr: superblock.chunk_root.get(),
            level: superblock.chunk_root_level,
            generation: superblock.chunk_root_generation.get(),
        };

        let mut fs = Fs {
            nodesize: superblock.nodesize.get(),
            superblock,
            devices,
            chunks,
            sectorsize,
            csum_type,
            csum_size,
            metadata_fsid,
            tree_root,
            chunk_root,
        };
        read_chunk_tree(&mut fs, mixed)?;
        Ok(fs)
    }

    pub fn device(&self, devid: u64) -> Option<&Device> {
        self.devices.iter().find(|device| device.devid == devid)
    }
}

/// Every item of the tree below `bytenr`, in the order of the keys.
fn collect_items(
    fs: &Fs,
    bytenr: u64,
    check: &Check,
    items: &mut Vec<(Key, Vec<u8>)>,
) -> Result<()> {
    let buf = read_tree_block(fs, bytenr, check)?;
    let bad_block = |e| Error::Corrupt(format!("bad tree block {bytenr}, {e}"));

    match block::parse_block(&buf).map_err(bad_block)? {
        View::Leaf {
            items: leaf_items,
            data,
            ..
        } => {
            for item in leaf_items {
                let data = item_data(data, item).map_err(bad_block)?;
                items.push((Key::from(&item.key), data.to_vec()));
            }
        }
        View::Node { header, ptrs } => {
            // The level is checked by `read_tree_block()`, so it goes down
            // to the leaves
            for ptr in ptrs {
                let child = Check {
                    level: Some(header.level - 1),
                    generation: Some(ptr.generation.get()),
                };
                collect_items(fs, ptr.blockptr.get(), &child, items)?;
            }
        }
    }
    Ok(())
}

/// Add the chunks of the chunk tree to the ones of the superblock, see
/// `btrfs_read_chunk_tree()`.
fn read_chunk_tree(fs: &mut Fs, mixed: bool) -> Result<()> {
    let root = fs.chunk_root;
    let check = Check {
        level: Some(root.level),
        generation: Some(root.generation),
    };
    let mut items = Vec::new();
    collect_items(fs, root.bytenr, &check, &mut items)
        .map_err(|e| Error::Corrupt(format!("cannot read the chunk tree: {e}")))?;

    for (key, data) in items {
        if key.objectid == objectid::FIRST_CHUNK_TREE && key.r#type == KeyType::CHUNK_ITEM {
            let entry = parse_chunk(key.offset, &data, fs.sectorsize, mixed)?;
            fs.chunks.insert(entry);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::consts::block_group;
    use crate::fs::testutil::*;

    #[test]
    fn open_reads_the_chunk_tree() {
        let device = TestDevice::new("open", &device_image((0x120000, 0), &[]));
        let fs = Fs::open(&device.0, &[]).unwrap();

        assert_eq!(fs.chunks.len(), 2);
        assert_eq!(
            fs.chunks.lookup(SYSTEM_START).unwrap().flags,
            block_group::SYSTEM
        );
        assert_eq!(
            fs.chunks.lookup(DATA_START + 4096).unwrap().flags,
            block_group::DATA
        );
        assert!(fs.chunks.lookup(DATA_START + (1 << 20)).is_none());
        assert_eq!(fs.tree_root.generation, 6);
        assert_eq!(fs.chunk_root.bytenr, CHUNK_ROOT);
    }

    #[test]
    fn tree_blocks_are_checked() {
        let device = TestDevice::new("check", &device_image((0x120000, 0), &[]));
        let fs = Fs::open(&device.0, &[]).unwrap();

        let good = Check {
            level: Some(0),
            generation: Some(5),
        };
        assert_eq!(
            read_tree_block(&fs, CHUNK_ROOT, &good).unwrap().len(),
            NODESIZE
        );
        assert!(read_tree_block(&fs, CHUNK_ROOT, &Check::default()).is_ok());

        let wrong_generation = Check {
            generation: Some(4),
            ..good
        };
        assert!(read_tree_block(&fs, CHUNK_ROOT, &wrong_generation).is_err());
        let wrong_level = Check {
            level: Some(1),
            ..good
        };
        assert!(read_tree_block(&fs, CHUNK_ROOT, &wrong_level).is_err());

        // Not aligned, not in a chunk, and not a tree block
        assert!(read_tree_block(&fs, CHUNK_ROOT + 1, &good).is_err());
        assert!(read_tree_block(&fs, 0x500000, &good).is_err());
        assert!(read_tree_block(&fs, DATA_START, &good).is_err());
    }

    #[test]
    fn damaged_chunk_tree_fails_to_open() {
        let mut image = device_image((0x120000, 0), &[]);
        image[CHUNK_ROOT as usize + 100] ^= 1;
        let device = TestDevice::new("damaged", &image);
        assert!(matches!(
            Fs::open(&device.0, &[]),
            Err(Error::Corrupt(msg)) if msg.contains("checksum verify failed")
        ));
    }

    #[test]
    fn other_devices_are_checked() {
        let device = TestDevice::new("first", &device_image((0x120000, 0), &[]));

        // The same device is not a second one
        let same = TestDevice::new("same", &device_image((0x120000, 0), &[]));
        assert!(matches!(
            Fs::open(&device.0, std::slice::from_ref(&same.0)),
            Err(Error::Corrupt(msg)) if msg.contains("devid 1")
        ));

        let missing = std::env::temp_dir().join("btrfs-fs-no-such-device");
        assert!(matches!(
            Fs::open(&device.0, &[missing]),
            Err(Error::Io { .. })
        ));
    }
}
