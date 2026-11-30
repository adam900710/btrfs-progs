# btrfs-rs (experimental)

Experimental Rust implementation of btrfs-progs.

The long term goal is a function-parity Rust version of btrfs-progs, not just
read-only tools. The near term goal is to evaluate the approach with
`inspect-internal dump-super` and `inspect-internal dump-tree`.

For evaluation only. Not part of the default build and not installed.

## Layout

One package, `btrfs-rs`, with a library and the command:

- `src/disk/`: the on-disk format. The structs and constants of
  `btrfs_tree.h`, checksums, and the layout of a tree block. No I/O.
- `src/fs/`: reading a filesystem. Devices, the superblock, the chunk map,
  `Fs::open()` (what `open_ctree()` is in C), reading tree blocks, tree search
  and finding the root of a tree.
- `src/lib.rs`: the library, which is `disk` and `fs`.
- `src/main.rs`, `src/cmds/`: the `btrfs-rs` command, with the same command
  and subcommand layout as `btrfs`. Implemented so far: `inspect-internal
  dump-super`.

## Building

```
cd rust
cargo build
cargo test
cargo clippy --all-targets
cargo fmt --check
```

All of these must be clean for every commit.

## Guidelines

For future development.

### Scope

- Aim for the same function as the C tools, not for the same code. Deprecated
  options can be dropped, and an option that depends on the order of the others
  can be made mutually exclusive. The output and the exit status of normal
  operation should stay the same. The text of usage errors from clap does not
  matter.
- Do not change the C code for the sake of the Rust code. The `rust/` directory
  must stay independent of the C build.

### Code style

- Many btrfs developers know C better than Rust. Write code that a C developer
  can read: plain data structs with public fields, and free functions in
  modules. Methods are for small things like constructors.
- Prefer early returns with `?` and `let ... else` over closure chains. Prefer
  a `for` loop with a `break` to `fold`, `take_while` or `map_or`. If a block
  needs a chain of `.ok()` and `.and_then()`, make it a small function that
  returns an `Option` and uses `?`.
- No `macro_rules!` unless there is no other way, and no `unsafe`.
- Keep one package. Split by modules, as the C code splits by directories,
  not by crates. The library has what several commands share, and the commands
  are in the binary.
- Follow the Rust naming conventions (RFC 430, the API Guidelines): types in
  `UpperCamelCase`, functions, fields and modules in `snake_case`, constants
  in `SCREAMING_SNAKE_CASE`. No `get_` prefix on getters, no `Btrfs` prefix on
  types. Keep the C name where it helps to grep, such as `search_slot()`.
- A function that fails on corrupted input returns a `Result`. It must not
  panic, so check sizes and indexes, and use `get()` and `checked_*` instead of
  indexing and arithmetic that can overflow. `unwrap()` and `expect()` are only
  for what can not fail.
- Keep the dependencies few, and add one only if the code would be much worse
  without it. Now: `zerocopy`, `clap`, and the hash crates.

### On-disk definitions

- All structs are in `src/disk/btrfs_tree.rs`, in the order of
  `btrfs_tree.h`, with the C names of the fields (`r#type` for `type`).
- Every struct has the `zerocopy` derives and a compile-time size check:
  `const _: () = assert!(size_of::<T>() == N);`
- A C union is a plain integer field with safe accessors, not a Rust union.
- Constants are in `consts.rs`, and each one is documented with the name of the
  C macro. Key types are associated consts of `KeyType`, which is a newtype so
  that unknown values are kept.
- Read and write the structs in place with `zerocopy`, such as
  `Header::ref_from_prefix()` and `mut_from_prefix()`. There are no
  per-field accessors like the ones of the C code.

### Reading a filesystem

- `Fs::open()` is the entry point. Tree blocks are read with
  `read_tree_block()`, which checks the checksum, bytenr, fsid, level and
  generation. Do not read a device behind its back.
- A `Path` owns the blocks it has read, and the data of an item borrows the
  path. Never keep references into a block longer than needed. Copy what is
  needed out of it.

### Commands

- A command is a module in `src/cmds/`, named like the C file, such
  as `inspect_dump_super.rs`. The options are a `clap` derive struct next to the
  code. Code that only one command uses stays in its module. Code that several
  commands use, such as printing keys, is in `print_tree.rs`.
- Printing functions take `out: &mut impl Write`. The command creates one
  `BufWriter` on the locked stdout, because the stdout of Rust is line
  buffered even to a file. Flush it before printing an error, with
  `error_flushing()`.
- A command reports its errors itself with `messages::error()`, like the C
  code, and returns `Failed`, which is exit status 1.

### Tests

- Unit tests check behaviour: a corrupted block is an error, a mapping is the
  one that was computed by hand. Do not add tests that compare the text of the
  output, golden files, or scripts that diff against the C tool.
- Tests that need a filesystem build a small device image in memory, see
  `src/fs/testutil.rs`. They do not need root or `mkfs.btrfs`.
- While developing, comparing with the C tools by hand on image files is fine.

### Commits

- The subject is `btrfs-progs: rust: ...`, and the commit message has only
  `Signed-off-by`, no `Co-Authored-By` or `Assisted-by`.
- A paragraph of the message has at most 4 lines.
- Every commit builds, and passes `cargo test`, `clippy` and `fmt --check`. A
  commit adds what it uses, so there is no dead code in the middle of a series.
- Keep commits small enough to review, but not one per file.
