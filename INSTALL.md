# Install Superdeep 0.1.0-alpha.1 from source

Use a 64-bit Linux x86-64 or Apple Silicon macOS host. Install Rust 1.89 or
newer with Cargo and a host Clang with its SDK, linker and C headers. On
Linux include GCC, binutils and zlib development files. On macOS use a
native arm64 shell with the Apple command line tools. Start in the directory
containing `Cargo.toml`. The compiler build uses no third-party Rust crates.

## Use a local prefix

```sh
scripts/install.sh --prefix "$PWD/build/tools"
export PATH="$PWD/build/tools/bin:$PATH"
command -v deep
deep --version
superdeep --version
deep run examples/hello.sd -- Superdeep
```

Both commands should print `deep 0.1.0-alpha.1` for the version. The program
prints `Hello, Superdeep!`. Run `deep describe --json` for the compiler
fingerprint and target. Source archives report revision `unknown`.

The installer checks both paths before installing. It refuses symlinks and
unrelated executables. Choose a fresh prefix if another program owns `deep`.
Without `--prefix` the script uses `PREFIX` or `$HOME/.local`. It can
replace an existing Superdeep installation in that prefix. To uninstall a
dedicated local installation, remove its two installed commands and undo
the PATH change.

## Build without installing

```sh
cargo build --release --locked --offline
target/release/deep check examples/hello.sd --json
target/release/superdeep test examples/frequency.sd --release
```

A release build optimizes the compiler. For a program, `deep run FILE.sd --fast`
selects the development path and `deep build FILE.sd --release` selects LLVM
optimization. See [backend selection](docs/backends.md#choose-a-backend).

## Optional components

- TLS programs need a trusted OpenSSL 3 shared library. The regression
  fixtures also invoke the OpenSSL 3 command. Check `openssl version`.
  On a Mac with Homebrew OpenSSL 3 already installed, use
  `export PATH="$(brew --prefix openssl@3)/bin:$PATH"` in the test shell.
- The [gateway](docs/gateway.md) uses Python 3.11+ with SQLite and TLS.
  The standalone generated tool runs without Python.
- See [WebAssembly](docs/webassembly.md) for linker and host choices,
  [compute](docs/gpu.md) for GPU requirements and
  [validation](bench/README.md) for contributor tools.

Return to the [quick start](README.md) or try `deep guide tools`.
