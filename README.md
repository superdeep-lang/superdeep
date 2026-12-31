<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/superdeep-on-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="assets/superdeep-on-light.svg">
  <img alt="Superdeep" src="assets/superdeep-on-light.svg" width="360">
</picture>

# Compiling Fast and Deep

*System One for you. System Two for machine code.*

Superdeep is a systems programming language for building agent-native software.
Write a typed function once and expose it as a CLI command, an MCP tool or
an A2A operation. The compiler gives people and coding agents the same
diagnostics, proof obligations and test results.

**First public alpha · 0.1.0-alpha.1** · [Install](INSTALL.md) · [Language](docs/language.md) · [Agent tools](docs/step91.md) · [Verification](docs/qa.md) · [Changes](CHANGELOG.md)

## Run your first program

Start at the source root on Apple Silicon macOS or Linux x86-64 with Rust
1.89 or newer, Cargo and Clang. The installer builds both command names offline.

```sh
scripts/install.sh --prefix "$PWD/build/tools"
export PATH="$PWD/build/tools/bin:$PATH"
deep run examples/hello.sd -- Superdeep
```

You should see `Hello, Superdeep!`. Try changing the greeting in
[hello.sd](examples/hello.sd) and run `deep check examples/hello.sd --json`
for a diagnostic your editor or agent can read.

## Turn a function into a tool

The starter includes a quota function. Try asking for 125 units when the
limit is 100. Run this from the source root after installation.

```sh
(
  set -e
  project="$(mktemp -d "$PWD/build/quota.XXXXXXXX")"
  deep init "$project" --agent
  cd "$project"
  deep tools --check
  deep verify main.sd --json --min-proofs 1
  deep build main.sd --release -o tool
  ./tool schema quota
  ./tool quota --requested 125 --json
)
```

The last command returns `{"value":100}`. Open `tools.sd` in the generated
project to change the implementation. Run `deep tools` to regenerate the
interfaces. [Explore the CLI, MCP and A2A examples](docs/step91.md) or
read about the [optional Python gateway](docs/step92.md).

## Make an agent show its work

A retry can return the right order ID and still reserve an item twice.
The [order suite](tests/step24.sd) simulates a lost response and checks
the reservation count after retrying.

```sh
deep qa tests/step24.sd --exact test_retry --require-event lost-response --json
```

- [Replay a failure](docs/step25.md). Shrink a failing order to 50 items,
  repair it and find a second bug with the full suite.
- [Evaluate a repair](docs/step28.md). Protect the original tests, check
  mutations and measure repeated trials.
- [Check an agent proposal](docs/step93.md). Let a local verifier reject an
  edit before the agent applies it.

Proofs cover the obligations reported for a particular program. Review
runtime guards, external effects and [trust boundaries](docs/threat-model.md)
before giving a tool access to files or services.

## Explore the language

[Native programs](docs/step34.md) · [WebAssembly](docs/step20.md) ·
[Networking](docs/system.md) · [GPU compute](docs/step33.md) ·
[Examples](examples/) · [Agent reference](skills/superdeep/SKILL.md)

This alpha is experimental. Syntax, tools and protocols may change.
See the [release notes](CHANGELOG.md), [contribution guide](CONTRIBUTING.md)
and [security policy](SECURITY.md).

Created by Superagentic AI. Choose [MIT](LICENSE-MIT) or
[Apache 2.0](LICENSE-APACHE) for Superdeep. See [third-party notices](NOTICE.md).
