# Building and testing

Requirements are those of [installation](installation.md).

## Workspace

| Crate | Content |
|---|---|
| `skugga-format` | Byte layouts and the GPT parser. No I/O, no unsafe code |
| `skugga-os` | The few operating system calls that `std` lacks. The only unsafe code in the product |
| `skugga-guard` | Decides whether a disk may be written, and is the only way to write one. No unsafe code |
| `skugga-repo` | Storage, packs, index, commit, locks, verify, prune |
| `skugga-engine` | Backup and restore, NTFS parser, image files |
| `skugga-cli` | The `skugga` program |

`fuzz/` holds the fuzz targets, `reqs/` the requirements, and `PLAN.md` the task plan.

## Checks

CI runs for every pull request and every push to `main`. On Windows and Linux, a lint job runs the first two
commands, and test jobs run the tests with [cargo-nextest](https://nexte.st/) (`--profile ci`, Windows in 4
shards) and the doctests. Further jobs check the minimum Rust version and build the fuzz targets and the
binaries. Every check is to take under 10 minutes; the slowest in run 53008800097, a Windows shard, took
427 s. macOS is the development
machine and is not covered by CI: run the checks there to cover the Apple-only code and tests. The tests take
about 17 minutes on an M-series Mac.

```bash
cargo fmt --all --check
```

```bash
cargo clippy --locked --all-targets -- -D warnings
```

```bash
cargo test --locked --no-fail-fast
```

With `rustup target add x86_64-pc-windows-gnu`, the Windows code of two crates can be linted on another
system:

```bash
cargo clippy --locked --target x86_64-pc-windows-gnu -p skugga-os -p skugga-guard --all-targets -- -D warnings
```

Some tests run on certain systems only; see the [test plan](test-plan.md). The Windows tests that create
VHDX files and shares work on GitHub-hosted runners only; on any other Windows computer they fail on purpose.

## Fuzzing

Needs a nightly toolchain and `cargo-fuzz` (CI uses 0.13.2). Write the seed inputs, then run a target:

```bash
cargo +nightly run --manifest-path fuzz/Cargo.toml --example seed_corpus
```

```bash
cargo +nightly fuzz run fuzz_config -- -max_total_time=60
```

`cargo +nightly fuzz list` shows the targets.

## NTFS test images

The images in `crates/skugga-engine/tests/data/ntfs` are committed; the tests need no extra tool.
`tools/make-ntfs-fixtures.sh` makes them again and needs Docker and a network.

## This site

The pages are the Markdown files in `docs/`, built with [mdBook](https://rust-lang.github.io/mdBook/)
(CI uses 0.5.4). A push to `main` that changes them publishes the site.

```bash
mdbook serve --open
```
