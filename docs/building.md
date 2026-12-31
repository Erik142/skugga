# Building and testing

Requirements are those of [installation](installation.md).

## Workspace

| Crate | Content |
|---|---|
| `skugga-format` | Byte layouts and the GPT parser. No I/O, no unsafe code |
| `skugga-os` | The few operating system calls that `std` lacks. The only unsafe code in the product |
| `skugga-repo` | Storage, packs, index, commit, locks, verify, prune |
| `skugga-engine` | Backup and restore, NTFS parser, image files |
| `skugga-cli` | The `skugga` program |

`fuzz/` holds the fuzz targets, `reqs/` the requirements, and `PLAN.md` the task plan.

## Checks

CI runs these on Windows and Linux for every pull request and every push to `main`. macOS is the development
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
