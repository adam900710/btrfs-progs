//! `btrfs-rs inspect-internal dump-super`, see `cmds/inspect-dump-super.c`.
//!
//! The deprecated options of the C version are not supported: `-i`, and `-s`
//! with a byte offset (use `--bytenr`).

use std::fs::File;
use std::io::{self, BufWriter, Seek, SeekFrom, Write};
use std::os::unix::fs::{FileExt, FileTypeExt};
use std::path::{Path, PathBuf};

use btrfs_rs::disk::consts::{
    compat_ro, header_flag, incompat, limits, magic, super_flag, super_offset, SUPER_INFO_SIZE,
    SUPER_MIRROR_MAX,
};
use btrfs_rs::disk::{csum, Chunk, DiskKey, KeyType, RootBackup, SuperBlock};
use clap::Args as ClapArgs;
use zerocopy::{FromBytes, FromZeros, IntoBytes};

use super::{Failed, Result};
use crate::messages::{error, error_flushing, strerror};
use crate::print_tree::{chunk_item_size, print_chunk_item, print_key};
use crate::util::uuid_unparse;

#[derive(ClapArgs)]
#[command(override_usage = "btrfs-rs inspect-internal dump-super [options] device [device...]")]
pub struct Args {
    /// print full superblock information, backup roots etc.
    #[arg(short, long)]
    full: bool,

    /// print information about all superblocks
    #[arg(short, long, conflicts_with_all = ["mirror", "bytenr"])]
    all: bool,

    /// specify which copy to print out (values: 0, 1, 2)
    #[arg(
        short = 's',
        long = "super",
        value_name = "NUMBER",
        value_parser = clap::value_parser!(u8).range(..3),
        conflicts_with = "bytenr"
    )]
    mirror: Option<u8>,

    /// attempt to dump superblocks with bad magic
    #[arg(short = 'F', long)]
    force: bool,

    /// specify alternate superblock offset
    #[arg(long, value_name = "BYTENR")]
    bytenr: Option<u64>,

    #[arg(required = true, value_name = "device")]
    devices: Vec<PathBuf>,
}

fn load_and_dump_sb(
    out: &mut impl Write,
    path: &Path,
    sb_bytenr: u64,
    full: bool,
    force: bool,
) -> Result {
    let name = path.display();

    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(e) => {
            error_flushing(out, format!("cannot open {name}: {}", strerror(&e)));
            return Err(Failed);
        }
    };
    let file_type = match file.metadata() {
        Ok(metadata) => metadata.file_type(),
        Err(e) => {
            error_flushing(
                out,
                format!(
                    "unable to stat {name} to when loading superblock: {}",
                    strerror(&e)
                ),
            );
            return Err(Failed);
        }
    };
    if file_type.is_block_device() || file_type.is_file() {
        let last_byte = match file.seek(SeekFrom::End(0)) {
            Ok(last_byte) => last_byte,
            Err(e) => {
                error_flushing(
                    out,
                    format!("cannot read end of file {name}: {}", strerror(&e)),
                );
                return Err(Failed);
            }
        };
        // No such superblock copy on a device this small
        if sb_bytenr > last_byte {
            return Ok(());
        }
    }

    let mut sb = SuperBlock::new_zeroed();
    match file.read_at(sb.as_mut_bytes(), sb_bytenr) {
        Ok(SUPER_INFO_SIZE) => {}
        // The device is too short for this copy
        Ok(0) => return Ok(()),
        Ok(read) => {
            error_flushing(
                out,
                format!(
                    "failed to read the superblock on {name} at {sb_bytenr} read {read}/{SUPER_INFO_SIZE} bytes"
                ),
            );
            error("error = 'Success', errno = 0");
            return Err(Failed);
        }
        Err(e) => {
            error_flushing(
                out,
                format!(
                    "failed to read the superblock on {name} at {sb_bytenr} read {}/{SUPER_INFO_SIZE} bytes",
                    u64::MAX
                ),
            );
            error(format!(
                "error = '{}', errno = {}",
                strerror(&e),
                e.raw_os_error().unwrap_or(0)
            ));
            return Err(Failed);
        }
    }

    writeln!(out, "superblock: bytenr={sb_bytenr}, device={name}")?;
    writeln!(
        out,
        "---------------------------------------------------------"
    )?;
    if sb.magic.get() != magic::BTRFS && !force {
        error_flushing(
            out,
            format!(
                "bad magic on superblock on {name} at {sb_bytenr} (use --force to dump it anyway)"
            ),
        );
        return Err(Failed);
    }
    print_superblock(out, &sb, full)?;
    writeln!(out)?;
    Ok(())
}

pub fn run(args: Args) -> Result {
    let sb_bytenr = match (args.mirror, args.bytenr) {
        (Some(mirror), _) => super_offset(usize::from(mirror)),
        (None, Some(bytenr)) => bytenr,
        (None, None) => super_offset(0),
    };
    let mut out = BufWriter::new(io::stdout().lock());

    for path in &args.devices {
        if args.all {
            for mirror in 0..SUPER_MIRROR_MAX {
                let sb_bytenr = super_offset(mirror);
                load_and_dump_sb(&mut out, path, sb_bytenr, args.full, args.force)?;
            }
        } else {
            load_and_dump_sb(&mut out, path, sb_bytenr, args.full, args.force)?;
        }
    }
    out.flush()?;
    Ok(())
}

const SUPER_FLAGS: &[(u64, &str)] = &[
    (header_flag::WRITTEN, "WRITTEN"),
    (header_flag::RELOC, "RELOC"),
    (super_flag::CHANGING_FSID, "CHANGING_FSID"),
    (super_flag::CHANGING_FSID_V2, "CHANGING_FSID_V2"),
    (super_flag::SEEDING, "SEEDING"),
    (super_flag::METADUMP, "METADUMP"),
    (super_flag::METADUMP_V2, "METADUMP_V2"),
    (super_flag::CHANGING_BG_TREE, "CHANGING_BG_TREE"),
    (super_flag::CHANGING_DATA_CSUM, "CHANGING_DATA_CSUM"),
    (super_flag::CHANGING_META_CSUM, "CHANGING_META_CSUM"),
];

const COMPAT_RO_FLAGS: &[(u64, &str)] = &[
    (compat_ro::FREE_SPACE_TREE, "FREE_SPACE_TREE"),
    (compat_ro::FREE_SPACE_TREE_VALID, "FREE_SPACE_TREE_VALID"),
    (compat_ro::VERITY, "VERITY"),
    (compat_ro::BLOCK_GROUP_TREE, "BLOCK_GROUP_TREE"),
];

const INCOMPAT_FLAGS: &[(u64, &str)] = &[
    (incompat::MIXED_BACKREF, "MIXED_BACKREF"),
    (incompat::DEFAULT_SUBVOL, "DEFAULT_SUBVOL"),
    (incompat::MIXED_GROUPS, "MIXED_GROUPS"),
    (incompat::COMPRESS_LZO, "COMPRESS_LZO"),
    (incompat::COMPRESS_ZSTD, "COMPRESS_ZSTD"),
    (incompat::BIG_METADATA, "BIG_METADATA"),
    (incompat::EXTENDED_IREF, "EXTENDED_IREF"),
    (incompat::RAID56, "RAID56"),
    (incompat::SKINNY_METADATA, "SKINNY_METADATA"),
    (incompat::NO_HOLES, "NO_HOLES"),
    (incompat::METADATA_UUID, "METADATA_UUID"),
    (incompat::RAID1C34, "RAID1C34"),
    (incompat::ZONED, "ZONED"),
    (incompat::EXTENT_TREE_V2, "EXTENT_TREE_V2"),
    (incompat::RAID_STRIPE_TREE, "RAID_STRIPE_TREE"),
    (incompat::SIMPLE_QUOTA, "SIMPLE_QUOTA"),
    (incompat::REMAP_TREE, "REMAP_TREE"),
];

fn print_readable_flag(out: &mut impl Write, flag: u64, names: &[(u64, &str)]) -> io::Result<()> {
    if flag == 0 {
        return Ok(());
    }
    let mut supported = 0;
    for (bit, _) in names {
        supported |= bit;
    }

    write!(out, "\t\t\t( ")?;
    let mut first = true;
    for (bit, name) in names {
        if flag & bit != 0 {
            if !first {
                write!(out, "|\n\t\t\t  ")?;
            }
            write!(out, "{name} ")?;
            first = false;
        }
    }
    let unknown = flag & !supported;
    if unknown != 0 {
        if !first {
            write!(out, "|\n\t\t\t  ")?;
        }
        write!(out, "unknown flag: 0x{unknown:x} ")?;
    }
    writeln!(out, ")")
}

fn sys_array_too_short(out: &mut impl Write, len: usize, offset: usize) {
    error_flushing(
        out,
        format!("sys_array too short to read {len} bytes at offset {offset}"),
    );
}

fn print_sys_chunk_array(out: &mut impl Write, sb: &SuperBlock) -> io::Result<()> {
    let array_size = sb.sys_chunk_array_size.get() as usize;
    if array_size > limits::SYSTEM_CHUNK_ARRAY_SIZE {
        error_flushing(
            out,
            format!(
                "sys_array_size {array_size} shouldn't exceed {} bytes",
                limits::SYSTEM_CHUNK_ARRAY_SIZE
            ),
        );
        return Ok(());
    }
    let array = &sb.sys_chunk_array[..array_size];

    let mut cur_offset = 0;
    let mut item = 0;
    while cur_offset < array_size {
        let Ok((key, _)) = DiskKey::ref_from_prefix(&array[cur_offset..]) else {
            sys_array_too_short(out, size_of::<DiskKey>(), cur_offset);
            return Ok(());
        };
        cur_offset += size_of::<DiskKey>();

        write!(out, "\titem {item} ")?;
        print_key(out, key)?;
        writeln!(out)?;

        if KeyType(key.r#type) != KeyType::CHUNK_ITEM {
            error_flushing(
                out,
                format!(
                    "unexpected item type {} in sys_array at offset {cur_offset}",
                    key.r#type
                ),
            );
            break;
        }

        // At least one chunk with one stripe must be present
        let Ok((chunk, _)) = Chunk::ref_from_prefix(&array[cur_offset..]) else {
            sys_array_too_short(out, chunk_item_size(1), cur_offset);
            return Ok(());
        };
        let num_stripes = chunk.num_stripes.get() as usize;
        if num_stripes == 0 {
            error_flushing(
                out,
                format!(
                    "invalid number of stripes {num_stripes} in sys_array at offset {cur_offset}"
                ),
            );
            break;
        }
        let len = chunk_item_size(num_stripes);
        if cur_offset + len > array_size {
            sys_array_too_short(out, len, cur_offset);
            return Ok(());
        }
        print_chunk_item(out, &array[cur_offset..cur_offset + len])?;
        cur_offset += len;
        item += 1;
    }
    Ok(())
}

fn print_root_backup(
    out: &mut impl Write,
    backup: &RootBackup,
    extent_tree_v2: bool,
) -> io::Result<()> {
    let extent_tree_str = if extent_tree_v2 {
        "backup_block_group_root"
    } else {
        "backup_extent_root"
    };

    writeln!(
        out,
        "\t\tbackup_tree_root:\t{}\tgen: {}\tlevel: {}",
        backup.tree_root.get(),
        backup.tree_root_gen.get(),
        backup.tree_root_level
    )?;
    writeln!(
        out,
        "\t\tbackup_chunk_root:\t{}\tgen: {}\tlevel: {}",
        backup.chunk_root.get(),
        backup.chunk_root_gen.get(),
        backup.chunk_root_level
    )?;
    writeln!(
        out,
        "\t\t{extent_tree_str}:\t{}\tgen: {}\tlevel: {}",
        backup.extent_root.get(),
        backup.extent_root_gen.get(),
        backup.extent_root_level
    )?;
    writeln!(
        out,
        "\t\tbackup_fs_root:\t\t{}\tgen: {}\tlevel: {}",
        backup.fs_root.get(),
        backup.fs_root_gen.get(),
        backup.fs_root_level
    )?;
    writeln!(
        out,
        "\t\tbackup_dev_root:\t{}\tgen: {}\tlevel: {}",
        backup.dev_root.get(),
        backup.dev_root_gen.get(),
        backup.dev_root_level
    )?;
    writeln!(
        out,
        "\t\tcsum_root:\t{}\tgen: {}\tlevel: {}",
        backup.csum_root.get(),
        backup.csum_root_gen.get(),
        backup.csum_root_level
    )?;
    writeln!(out, "\t\tbackup_total_bytes:\t{}", backup.total_bytes.get())?;
    writeln!(out, "\t\tbackup_bytes_used:\t{}", backup.bytes_used.get())?;
    writeln!(out, "\t\tbackup_num_devices:\t{}", backup.num_devices.get())?;
    writeln!(out)
}

fn print_backup_roots(out: &mut impl Write, sb: &SuperBlock) -> io::Result<()> {
    let extent_tree_v2 = sb.incompat_flags.get() & incompat::EXTENT_TREE_V2 != 0;

    for (i, backup) in sb.super_roots.iter().enumerate() {
        let empty = backup.tree_root.get() == 0 && backup.tree_root_gen.get() == 0;
        if !empty {
            writeln!(out, "\tbackup {i}:")?;
            print_root_backup(out, backup, extent_tree_v2)?;
        }
    }
    Ok(())
}

/// Printable ASCII is shown as is, everything else as '.'
fn printable(byte: u8) -> char {
    if (0x20..0x7f).contains(&byte) {
        byte as char
    } else {
        '.'
    }
}

/// `btrfs_print_superblock()`
pub fn print_superblock(out: &mut impl Write, sb: &SuperBlock, full: bool) -> io::Result<()> {
    let metadata_uuid_present = sb.incompat_flags.get() & incompat::METADATA_UUID != 0;

    let csum_type = sb.csum_type.get();
    write!(out, "csum_type\t\t{csum_type} (")?;
    let csum_size = match csum::info(csum_type) {
        Some(info) => {
            write!(out, "{}", info.name)?;
            info.size
        }
        None => {
            write!(out, "INVALID")?;
            limits::CSUM_SIZE
        }
    };
    writeln!(out, ")")?;
    writeln!(out, "csum_size\t\t{csum_size}")?;

    write!(out, "csum\t\t\t0x")?;
    for byte in &sb.csum[..csum_size] {
        write!(out, "{byte:02x}")?;
    }
    match csum::compute(csum_type, &sb.as_bytes()[limits::CSUM_SIZE..]) {
        None => writeln!(out, " [UNKNOWN CSUM TYPE OR SIZE]")?,
        Some(csum) if csum[..csum_size] == sb.csum[..csum_size] => writeln!(out, " [match]")?,
        Some(_) => writeln!(out, " [DON'T MATCH]")?,
    }

    writeln!(out, "bytenr\t\t\t{}", sb.bytenr.get())?;
    writeln!(out, "flags\t\t\t0x{:x}", sb.flags.get())?;
    print_readable_flag(out, sb.flags.get(), SUPER_FLAGS)?;

    write!(out, "magic\t\t\t")?;
    for byte in sb.magic.as_bytes() {
        write!(out, "{}", printable(*byte))?;
    }
    if sb.magic.get() == btrfs_rs::disk::consts::magic::BTRFS {
        writeln!(out, " [match]")?;
    } else {
        writeln!(out, " [DON'T MATCH]")?;
    }

    writeln!(out, "fsid\t\t\t{}", uuid_unparse(&sb.fsid))?;
    writeln!(out, "metadata_uuid\t\t{}", uuid_unparse(&sb.metadata_uuid))?;

    write!(out, "label\t\t\t")?;
    for &byte in &sb.label {
        if byte == 0 {
            break;
        }
        write!(out, "{}", printable(byte))?;
    }
    writeln!(out)?;

    writeln!(out, "generation\t\t{}", sb.generation.get())?;
    writeln!(out, "root\t\t\t{}", sb.root.get())?;
    writeln!(out, "sys_array_size\t\t{}", sb.sys_chunk_array_size.get())?;
    writeln!(
        out,
        "chunk_root_generation\t{}",
        sb.chunk_root_generation.get()
    )?;
    writeln!(out, "root_level\t\t{}", sb.root_level)?;
    writeln!(out, "chunk_root\t\t{}", sb.chunk_root.get())?;
    writeln!(out, "chunk_root_level\t{}", sb.chunk_root_level)?;
    writeln!(out, "log_root\t\t{}", sb.log_root.get())?;
    writeln!(
        out,
        "log_root_transid (deprecated)\t{}",
        sb.__unused_log_root_transid.get()
    )?;
    writeln!(out, "log_root_level\t\t{}", sb.log_root_level)?;
    writeln!(out, "total_bytes\t\t{}", sb.total_bytes.get())?;
    writeln!(out, "bytes_used\t\t{}", sb.bytes_used.get())?;
    writeln!(out, "sectorsize\t\t{}", sb.sectorsize.get())?;
    writeln!(out, "nodesize\t\t{}", sb.nodesize.get())?;
    writeln!(out, "leafsize (deprecated)\t{}", sb.__unused_leafsize.get())?;
    writeln!(out, "stripesize\t\t{}", sb.stripesize.get())?;
    writeln!(out, "root_dir\t\t{}", sb.root_dir_objectid.get())?;
    writeln!(out, "num_devices\t\t{}", sb.num_devices.get())?;
    writeln!(out, "compat_flags\t\t0x{:x}", sb.compat_flags.get())?;
    writeln!(out, "compat_ro_flags\t\t0x{:x}", sb.compat_ro_flags.get())?;
    print_readable_flag(out, sb.compat_ro_flags.get(), COMPAT_RO_FLAGS)?;
    writeln!(out, "incompat_flags\t\t0x{:x}", sb.incompat_flags.get())?;
    print_readable_flag(out, sb.incompat_flags.get(), INCOMPAT_FLAGS)?;
    writeln!(out, "cache_generation\t{}", sb.cache_generation.get())?;
    writeln!(
        out,
        "uuid_tree_generation\t{}",
        sb.uuid_tree_generation.get()
    )?;

    let dev_item = &sb.dev_item;
    writeln!(out, "dev_item.uuid\t\t{}", uuid_unparse(&dev_item.uuid))?;
    let expected_fsid = if metadata_uuid_present {
        &sb.metadata_uuid
    } else {
        &sb.fsid
    };
    writeln!(
        out,
        "dev_item.fsid\t\t{} {}",
        uuid_unparse(&dev_item.fsid),
        if dev_item.fsid == *expected_fsid {
            "[match]"
        } else {
            "[DON'T MATCH]"
        }
    )?;
    writeln!(out, "dev_item.type\t\t{}", dev_item.r#type.get())?;
    writeln!(out, "dev_item.total_bytes\t{}", dev_item.total_bytes.get())?;
    writeln!(out, "dev_item.bytes_used\t{}", dev_item.bytes_used.get())?;
    writeln!(out, "dev_item.io_align\t{}", dev_item.io_align.get())?;
    writeln!(out, "dev_item.io_width\t{}", dev_item.io_width.get())?;
    writeln!(out, "dev_item.sector_size\t{}", dev_item.sector_size.get())?;
    writeln!(out, "dev_item.devid\t\t{}", dev_item.devid.get())?;
    writeln!(out, "dev_item.dev_group\t{}", dev_item.dev_group.get())?;
    writeln!(out, "dev_item.seek_speed\t{}", dev_item.seek_speed)?;
    writeln!(out, "dev_item.bandwidth\t{}", dev_item.bandwidth)?;
    writeln!(out, "dev_item.generation\t{}", dev_item.generation.get())?;

    if full {
        writeln!(out, "sys_chunk_array[{}]:", limits::SYSTEM_CHUNK_ARRAY_SIZE)?;
        print_sys_chunk_array(out, sb)?;
        writeln!(out, "backup_roots[{}]:", limits::NUM_BACKUP_ROOTS)?;
        print_backup_roots(out, sb)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A device file with one superblock at the primary location, removed on
    /// drop.
    struct TestDevice(PathBuf);

    impl TestDevice {
        fn new(name: &str, magic: u64) -> TestDevice {
            let path =
                std::env::temp_dir().join(format!("btrfs-rs-{}-{name}.img", std::process::id()));
            let mut sb = SuperBlock::new_zeroed();
            sb.magic = magic.into();

            let mut image = vec![0u8; super_offset(0) as usize];
            image.extend_from_slice(sb.as_bytes());
            std::fs::write(&path, image).unwrap();
            TestDevice(path)
        }

        /// The result, and the number of bytes written
        fn dump(&self, bytenr: u64, force: bool) -> (Result, usize) {
            let mut out = Vec::new();
            let result = load_and_dump_sb(&mut out, &self.0, bytenr, false, force);
            (result, out.len())
        }
    }

    impl Drop for TestDevice {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    #[test]
    fn bad_magic_needs_force() {
        let device = TestDevice::new("magic", 0);
        assert!(device.dump(super_offset(0), false).0.is_err());
        assert!(device.dump(super_offset(0), true).0.is_ok());
    }

    #[test]
    fn a_copy_beyond_the_end_of_the_device_is_skipped() {
        let device = TestDevice::new("end", magic::BTRFS);
        let (result, written) = device.dump(super_offset(1), false);
        assert!(result.is_ok());
        assert_eq!(written, 0);
    }

    #[test]
    fn a_partial_copy_is_an_error() {
        let device = TestDevice::new("partial", magic::BTRFS);
        assert!(device.dump(super_offset(0) + 100, false).0.is_err());
    }
}
