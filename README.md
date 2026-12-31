<picture>
  <source media="(max-width: 640px) and (prefers-color-scheme: dark)" srcset="assets/superdeep-mobile-dark.png">
  <source media="(max-width: 640px)" srcset="assets/superdeep-mobile-light.png">
  <source media="(prefers-color-scheme: dark)" srcset="assets/superdeep-wide-dark.png">
  <img alt="Superdeep · Compiling Fast and Deep" src="assets/superdeep-wide-light.png" width="100%">
</picture>

<p align="center">
  <strong>A furiously fast programming language for building agent-native software.</strong><br>
  <em>System One for you. System Two for machine code.</em>
</p>

<p align="center">
  <a href="#quick-start"><strong>Get started</strong></a> &nbsp;·&nbsp;
  <a href="docs/README.md">Documentation</a> &nbsp;·&nbsp;
  <a href="examples/">Examples</a> &nbsp;·&nbsp;
  <a href="docs/agent-tools.md">Agent tools</a> &nbsp;·&nbsp;
  <a href="docs/qa.md">Verification &amp; QA</a>
</p>

## One function, three interfaces

Write a typed function in Superdeep. The compiler turns it into a **CLI command**,
an **MCP tool** and an **A2A operation**. Each calls the same implementation.

This function from the [starter project](src/tools/starter.in) keeps a request within a quota.

```sd
pub verified fn quota(requested: int) -> int
    ensures(result >= 0 and result <= 100) {
    if requested < 0 { return 0 }
    if requested > 100 { return 100 }
    return requested
}
```

The `ensures` clause gives the compiler a precise claim to check. For every
integer input, the result must be between 0 and 100. An agent can read the
proof report as JSON and see which obligations remain open.

## Quick start

**Alpha 0.1.0-alpha.1** · Apple Silicon macOS and Linux x86-64 · [Installation guide](INSTALL.md)

### 1. Install the compiler

Start in the repository root with Rust 1.89 or newer, Cargo and Clang.
The installer builds both `deep` and `superdeep` offline.

```sh
scripts/install.sh --prefix "$PWD/build/tools"
export PATH="$PWD/build/tools/bin:$PATH"
deep run examples/hello.sd -- Superdeep
```

You should see `Hello, Superdeep!`

### 2. Generate a tool

Create a fresh directory for the starter. Inspect `build/quota/tools.sd` to
see the function above and the tests that ship with it.

```sh
deep init build/quota --agent
deep tools build/quota/tools.sd --check
deep build build/quota/main.sd --release -o build/quota/tool
./build/quota/tool quota --requested 125 --json
```

The tool returns `{"value":100}`. Try a negative request, then inspect
the input and output types with `./build/quota/tool schema quota`.

### 3. Verify the contract and run the tests

```sh
deep verify build/quota/main.sd --json --min-proofs 1
deep test build/quota/main.sd --release
```

The proof checks the declared bounds. The tests also check that a request
for 30 returns 30. A function that always returned zero would meet the
bounds and fail that test.

## Verification, testing and evals built in

What happens when an order succeeds but the response gets lost? The client
retries. The [order suite](tests/step24.sd) checks that the retry reserves
the item only once.

```sh
deep qa tests/step24.sd --exact test_retry --require-event lost-response --json
```

| Try it | What you can check |
| --- | --- |
| [Replay a failure](docs/replay.md) | Shrink a failing order to 50 items, repair it and catch a second bug in the full suite. |
| [Evaluate a repair](docs/repair.md) | Protect the original tests, introduce mutations and measure how often an agent succeeds across trials. |
| [Review an agent edit](docs/verified-edits.md) | Run a local verifier before applying a proposed change. |

## Explore Superdeep

[Language reference](docs/language.md) · [Coding agent example](examples/coding_agent/tools.sd) · [Local gateway](docs/gateway.md) · [Native builds](docs/backends.md) · [WebAssembly](docs/webassembly.md) · [GPU compute](docs/gpu.md)

This alpha is experimental. Read the [release notes](CHANGELOG.md) and
[trust boundaries](docs/threat-model.md) before giving a tool access to files or services.

---

<p align="center">
  <img src="assets/needle-d.svg" width="54" alt="Superdeep"><br>
  Created by <a href="https://super-agentic.ai/"><strong>Superagentic AI</strong></a><br>
  <a href="LICENSE">Apache License 2.0</a> &nbsp;·&nbsp;
  <a href="NOTICE.md">Third-party notices</a> &nbsp;·&nbsp;
  <a href="CONTRIBUTING.md">Contribute</a> &nbsp;·&nbsp;
  <a href="SECURITY.md">Security</a>
</p>
