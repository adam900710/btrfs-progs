//! Text output of on-disk structures that several commands print, see
//! `kernel-shared/print-tree.c`.

use std::io::{self, Write};

use btrfs_rs::disk::consts::{block_group, objectid};
use btrfs_rs::disk::{Chunk, DiskKey, KeyType, Stripe};
use zerocopy::FromBytes;

use crate::util::uuid_unparse;

fn qgroup_subvolid(qgroupid: u64) -> u64 {
    qgroupid & ((1 << btrfs_rs::disk::consts::qgroup::LEVEL_SHIFT) - 1)
}

fn key_type_name(key_type: KeyType) -> Option<&'static str> {
    Some(match key_type {
        KeyType::INODE_ITEM => "INODE_ITEM",
        KeyType::INODE_REF => "INODE_REF",
        KeyType::INODE_EXTREF => "INODE_EXTREF",
        KeyType::DIR_ITEM => "DIR_ITEM",
        KeyType::DIR_INDEX => "DIR_INDEX",
        KeyType::DIR_LOG_ITEM => "DIR_LOG_ITEM",
        KeyType::DIR_LOG_INDEX => "DIR_LOG_INDEX",
        KeyType::XATTR_ITEM => "XATTR_ITEM",
        KeyType::FSCRYPT_INODE_CTX => "FSCRYPT_INODE_CTX",
        KeyType::FSCRYPT_CTX => "FSCRYPT_CTX",
        KeyType::VERITY_DESC_ITEM => "VERITY_DESC_ITEM",
        KeyType::VERITY_MERKLE_ITEM => "VERITY_MERKLE_ITEM",
        KeyType::ORPHAN_ITEM => "ORPHAN_ITEM",
        KeyType::ROOT_ITEM => "ROOT_ITEM",
        KeyType::ROOT_REF => "ROOT_REF",
        KeyType::ROOT_BACKREF => "ROOT_BACKREF",
        KeyType::EXTENT_ITEM => "EXTENT_ITEM",
        KeyType::METADATA_ITEM => "METADATA_ITEM",
        KeyType::TREE_BLOCK_REF => "TREE_BLOCK_REF",
        KeyType::SHARED_BLOCK_REF => "SHARED_BLOCK_REF",
        KeyType::EXTENT_DATA_REF => "EXTENT_DATA_REF",
        KeyType::SHARED_DATA_REF => "SHARED_DATA_REF",
        KeyType::EXTENT_REF_V0 => "EXTENT_REF_V0",
        KeyType::EXTENT_OWNER_REF => "EXTENT_OWNER_REF",
        KeyType::CSUM_ITEM => "CSUM_ITEM",
        KeyType::EXTENT_CSUM => "EXTENT_CSUM",
        KeyType::EXTENT_DATA => "EXTENT_DATA",
        KeyType::BLOCK_GROUP_ITEM => "BLOCK_GROUP_ITEM",
        KeyType::FREE_SPACE_INFO => "FREE_SPACE_INFO",
        KeyType::FREE_SPACE_EXTENT => "FREE_SPACE_EXTENT",
        KeyType::FREE_SPACE_BITMAP => "FREE_SPACE_BITMAP",
        KeyType::CHUNK_ITEM => "CHUNK_ITEM",
        KeyType::DEV_ITEM => "DEV_ITEM",
        KeyType::DEV_EXTENT => "DEV_EXTENT",
        KeyType::TEMPORARY_ITEM => "TEMPORARY_ITEM",
        KeyType::DEV_REPLACE => "DEV_REPLACE",
        KeyType::STRING_ITEM => "STRING_ITEM",
        KeyType::QGROUP_STATUS => "QGROUP_STATUS",
        KeyType::QGROUP_RELATION => "QGROUP_RELATION",
        KeyType::QGROUP_INFO => "QGROUP_INFO",
        KeyType::QGROUP_LIMIT => "QGROUP_LIMIT",
        KeyType::PERSISTENT_ITEM => "PERSISTENT_ITEM",
        KeyType::UUID_KEY_SUBVOL => "UUID_KEY_SUBVOL",
        KeyType::UUID_KEY_RECEIVED_SUBVOL => "UUID_KEY_RECEIVED_SUBVOL",
        KeyType::RAID_STRIPE => "RAID_STRIPE",
        KeyType::IDENTITY_REMAP => "IDENTITY_REMAP",
        KeyType::REMAP => "REMAP",
        KeyType::REMAP_BACKREF => "REMAP_BACKREF",
        _ => return None,
    })
}

fn key_type_string(objectid: u64, key_type: KeyType) -> String {
    if key_type.0 == 0 && objectid == btrfs_rs::disk::consts::objectid::FREE_SPACE {
        return "UNTYPED".to_string();
    }
    match key_type_name(key_type) {
        Some(name) => name.to_string(),
        None => format!("UNKNOWN.{}", key_type.0),
    }
}

fn objectid_string(id: u64, key_type: KeyType) -> String {
    match key_type {
        KeyType::PERSISTENT_ITEM => {
            return if id == objectid::DEV_STATS {
                "DEV_STATS".to_string()
            } else {
                id.to_string()
            };
        }
        KeyType::DEV_EXTENT => return id.to_string(),
        KeyType::QGROUP_RELATION => {
            return format!(
                "{}/{}",
                btrfs_rs::disk::qgroup_level(id),
                qgroup_subvolid(id)
            );
        }
        KeyType::UUID_KEY_SUBVOL | KeyType::UUID_KEY_RECEIVED_SUBVOL => {
            return format!("0x{id:016x}");
        }
        _ => {}
    }

    let name = match id {
        // Same value as DEV_ITEMS, told apart by the key type
        objectid::ROOT_TREE if key_type == KeyType::DEV_ITEM => "DEV_ITEMS",
        objectid::ROOT_TREE => "ROOT_TREE",
        objectid::EXTENT_TREE => "EXTENT_TREE",
        objectid::CHUNK_TREE => "CHUNK_TREE",
        objectid::DEV_TREE => "DEV_TREE",
        objectid::FS_TREE => "FS_TREE",
        objectid::ROOT_TREE_DIR => "ROOT_TREE_DIR",
        objectid::CSUM_TREE => "CSUM_TREE",
        objectid::BALANCE => "BALANCE",
        objectid::ORPHAN => "ORPHAN",
        objectid::TREE_LOG => "TREE_LOG",
        objectid::TREE_LOG_FIXUP => "LOG_FIXUP",
        objectid::TREE_RELOC => "TREE_RELOC",
        objectid::DATA_RELOC_TREE => "DATA_RELOC_TREE",
        objectid::EXTENT_CSUM => "EXTENT_CSUM",
        objectid::FREE_SPACE => "FREE_SPACE",
        objectid::FREE_INO => "FREE_INO",
        objectid::QUOTA_TREE => "QUOTA_TREE",
        objectid::UUID_TREE => "UUID_TREE",
        objectid::FREE_SPACE_TREE => "FREE_SPACE_TREE",
        objectid::MULTIPLE => "MULTIPLE",
        objectid::BLOCK_GROUP_TREE => "BLOCK_GROUP_TREE",
        objectid::CSUM_CHANGE => "CSUM_CHANGE",
        objectid::RAID_STRIPE_TREE => "RAID_STRIPE_TREE",
        objectid::REMAP_TREE => "REMAP_TREE",
        u64::MAX => "-1",
        objectid::FIRST_CHUNK_TREE if key_type == KeyType::CHUNK_ITEM => "FIRST_CHUNK_TREE",
        _ => return id.to_string(),
    };
    name.to_string()
}

/// `btrfs_print_key()`
pub fn print_key(out: &mut impl Write, key: &DiskKey) -> io::Result<()> {
    let id = key.objectid.get();
    let key_type = KeyType(key.r#type);
    let offset = key.offset.get();

    write!(
        out,
        "key ({} {}",
        objectid_string(id, key_type),
        key_type_string(id, key_type)
    )?;
    match key_type {
        KeyType::QGROUP_RELATION | KeyType::QGROUP_INFO | KeyType::QGROUP_LIMIT => write!(
            out,
            " {}/{})",
            btrfs_rs::disk::qgroup_level(offset),
            qgroup_subvolid(offset)
        ),
        KeyType::UUID_KEY_SUBVOL | KeyType::UUID_KEY_RECEIVED_SUBVOL => {
            write!(out, " 0x{offset:016x})")
        }
        // The offset is the tree id, which can be negative for a reloc tree
        KeyType::ROOT_ITEM if id == objectid::TREE_RELOC => {
            write!(out, " {})", objectid_string(offset, key_type))
        }
        KeyType::ROOT_ITEM => write!(out, " {offset})"),
        _ if offset == u64::MAX => write!(out, " -1)"),
        _ => write!(out, " {offset})"),
    }
}

/// The `bg_flags_to_str()` of print-tree.c, including how it joins the names.
fn bg_flags_to_str(flags: u64) -> String {
    let mut ret = String::new();
    let mut empty = true;

    if flags & block_group::DATA != 0 {
        empty = false;
        ret.push_str("DATA");
    }
    for (bit, name) in [
        (block_group::METADATA, "METADATA"),
        (block_group::SYSTEM, "SYSTEM"),
        (block_group::METADATA_REMAP, "METADATA_REMAP"),
    ] {
        if flags & bit != 0 {
            if !empty {
                ret.push('|');
            }
            ret.push_str(name);
        }
    }

    // Name of the profile, like `btrfs_bg_type_to_raid_name()`
    let profile = if flags & block_group::RAID10 != 0 {
        "RAID10"
    } else if flags & block_group::RAID1 != 0 {
        "RAID1"
    } else if flags & block_group::RAID1C3 != 0 {
        "RAID1C3"
    } else if flags & block_group::RAID1C4 != 0 {
        "RAID1C4"
    } else if flags & block_group::DUP != 0 {
        "DUP"
    } else if flags & block_group::RAID0 != 0 {
        "RAID0"
    } else if flags & block_group::RAID5 != 0 {
        "RAID5"
    } else if flags & block_group::RAID6 != 0 {
        "RAID6"
    } else {
        "single"
    };
    if !profile.starts_with("SINGLE") {
        ret.push('|');
        ret.push_str(profile);
    }
    ret
}

/// `btrfs_chunk_item_size()`
pub fn chunk_item_size(num_stripes: usize) -> usize {
    size_of::<Chunk>() + size_of::<Stripe>() * (num_stripes - 1)
}

/// The chunk and its further stripes, if the whole item is in `data`.
fn parse_chunk_item(data: &[u8]) -> Option<(&Chunk, &[Stripe])> {
    let (chunk, rest) = Chunk::ref_from_prefix(data).ok()?;
    // The first stripe is part of `Chunk`
    let more = (chunk.num_stripes.get() as usize).checked_sub(1)?;
    let (more, _) = <[Stripe]>::ref_from_prefix_with_elems(rest, more).ok()?;
    Some((chunk, more))
}

fn print_stripe(out: &mut impl Write, index: usize, stripe: &Stripe) -> io::Result<()> {
    writeln!(
        out,
        "\t\t\tstripe {index} devid {} offset {}",
        stripe.devid.get(),
        stripe.offset.get()
    )?;
    writeln!(out, "\t\t\tdev_uuid {}", uuid_unparse(&stripe.dev_uuid))
}

/// `print_chunk_item()`, `data` is the item payload.
pub fn print_chunk_item(out: &mut impl Write, data: &[u8]) -> io::Result<()> {
    let Some((chunk, more)) = parse_chunk_item(data) else {
        return writeln!(out, "\t\tchunk item invalid");
    };

    writeln!(
        out,
        "\t\tlength {} owner {} stripe_len {} type {}",
        chunk.length.get(),
        chunk.owner.get(),
        chunk.stripe_len.get(),
        bg_flags_to_str(chunk.r#type.get())
    )?;
    writeln!(
        out,
        "\t\tio_align {} io_width {} sector_size {}",
        chunk.io_align.get(),
        chunk.io_width.get(),
        chunk.sector_size.get()
    )?;
    writeln!(
        out,
        "\t\tnum_stripes {} sub_stripes {}",
        chunk.num_stripes.get(),
        chunk.sub_stripes.get()
    )?;
    print_stripe(out, 0, &chunk.stripe)?;
    for (i, stripe) in more.iter().enumerate() {
        print_stripe(out, i + 1, stripe)?;
    }
    Ok(())
}
