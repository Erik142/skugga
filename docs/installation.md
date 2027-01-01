# Installation

Experimental pre-releases on the [releases page](https://github.com/Erik142/skugga/releases), if there are
any yet, have binaries for Windows (x86_64) and Linux (x86_64 and arm64), with a `SHA256SUMS` file.
The binaries are not code signed. There is no package. Otherwise build from source.

## Requirements

- Rust 1.91 or newer ([rustup](https://rustup.rs)).
- A C compiler, for zstd: Xcode command line tools on macOS, `build-essential` or the like on Linux,
  Visual Studio Build Tools with the C++ workload on Windows. On Windows it has to be MSVC, which also
  compiles the C++ code for snapshots.
- Linux or Windows. macOS is used for development but is not covered by CI or releases. Restoring to a file needs Unix or Windows.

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
