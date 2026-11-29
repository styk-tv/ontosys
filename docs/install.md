# Install

ontosys is a single binary with no runtime dependencies.

## Linux (amd64 or arm64)

```bash
curl -fsSL https://raw.githubusercontent.com/styk-tv/ontosys/main/install.sh | sh
```

The installer picks your architecture, downloads the latest release, and puts
`ontosys` in `/usr/local/bin`. It asks for `sudo` if it can't write to that
directory. Two variables change what it does:

```bash
VERSION=v0.10 sh install.sh              # a specific release
PREFIX=$HOME/.local/bin sh install.sh    # a directory of your own
```

You can also download a release yourself and check it against `SHA256SUMS`,
which every release publishes:

```bash
curl -fsSLO https://github.com/styk-tv/ontosys/releases/latest/download/ontosys-linux-amd64
curl -fsSLO https://github.com/styk-tv/ontosys/releases/latest/download/SHA256SUMS
sha256sum --ignore-missing -c SHA256SUMS
chmod +x ontosys-linux-amd64 && sudo mv ontosys-linux-amd64 /usr/local/bin/ontosys
```

## macOS and everything else: build it with Cargo

No macOS binary is published yet. Building it takes about a minute. You need
[Rust](https://rustup.rs) and a C compiler, because the tree-sitter grammars
are C. On macOS the compiler comes with the Xcode Command Line Tools
(`xcode-select --install`).

```bash
cargo install --locked --git https://github.com/styk-tv/ontosys --tag v0.10
```

This puts `ontosys` in `~/.cargo/bin`. To build from a clone instead:

```bash
git clone https://github.com/styk-tv/ontosys
cd ontosys
cargo install --locked --path .
```

## Check

```bash
ontosys --version      # ontosys 0.10.0
```

If it prints something else, another program called `ontosys` comes first on
your `PATH`. `which -a ontosys` lists every one it can find.

Next: [Usage](usage.md).
