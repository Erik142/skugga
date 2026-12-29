# Installation

There are no prebuilt binaries and no package. Build from source.

## Requirements

- Rust 1.91 or newer ([rustup](https://rustup.rs)).
- A C compiler, for zstd: Xcode command line tools on macOS, `build-essential` or the like on Linux,
  Visual Studio Build Tools with the C++ workload on Windows.
- macOS, Linux or Windows. Restoring to a file needs Unix or Windows.

## Build

```bash
git clone https://github.com/Erik142/skugga.git
```

```bash
cd skugga && cargo build --release --locked
```

The program is `target/release/skugga` (`skugga.exe` on Windows).

## Install

To put `skugga` in `~/.cargo/bin`:

```bash
cargo install --locked --path crates/skugga-cli
```

## Update and uninstall

To update, pull and build again. The repository format is not frozen yet: keep the version that wrote a
repository until you know that the new one reads it.

```bash
cargo uninstall skugga-cli
```

skugga writes no configuration files of its own. Repositories are plain directories; delete them yourself.
