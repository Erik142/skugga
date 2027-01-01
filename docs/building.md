# Building and testing

Requirements are those of [installation](installation.md).

## Workspace

| Crate | Content |
|---|---|
| `skugga-format` | Byte layouts and the GPT parser. No I/O, no unsafe code |
| `skugga-os` | The few operating system calls that `std` lacks. Unsafe code |
| `skugga-guard` | Decides whether a disk may be written, and is the only way to write one. No unsafe code |
| `skugga-repo` | Storage, packs, index, commit, locks, verify, prune |
| `skugga-engine` | Backup and restore, NTFS parser, image files |
| `skugga-windows` | The disks of a running Windows as a backup source: VSS and BitLocker through a C++ shim. Unsafe code; empty on other systems |
| `skugga-cli` | The `skugga` program |

`fuzz/` holds the fuzz targets, `reqs/` the requirements, and `PLAN.md` the task plan.

## Checks

CI runs for every pull request and every push to `main`. On Windows and Linux, a lint job runs the first two
commands, and test jobs run the tests with [cargo-nextest](https://nexte.st/) (`--profile ci`, Windows in 5
shards) and the doctests. The tests that take snapshots (binaries `vss_*`) run in 16 further Windows jobs.
Further jobs check the minimum Rust version and build the fuzz targets and the binaries. Every check is to
take under 10 minutes; the slowest in run 53110126536, a snapshot job, took 478 s. The jobs in `ci.yml` are
stopped after 10 minutes, and a test after 5. macOS is the development machine and is not covered by CI: run
the checks there to cover the Apple-only code and tests. The tests take about 17 minutes on an M-series Mac.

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

On Windows, build with the MSVC toolchain: the C++ shim of `skugga-windows` needs the VSS headers and
libraries, and is not compiled for other targets, so a GNU build of `skugga` is not supported. The tests of
`skugga-windows` enable its feature `delete-snapshots`, which does not compile with `--release`.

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
