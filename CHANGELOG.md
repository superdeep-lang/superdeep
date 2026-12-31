# Changelog

## 0.1.0-alpha.1 · Unreleased

This is Superdeep’s first public alpha. Earlier version numbers were internal
development milestones.

- Build native programs with `deep` or its alias `superdeep`. Use incremental
  development builds, LLVM release builds and [WebAssembly](docs/webassembly.md).
- Check ownership, types and [contracts](docs/language.md) before linking.
  Read machine-readable diagnostics and proof obligations with `--json`.
- Generate CLI commands, [MCP tools and A2A operations](docs/agent-tools.md)
  from typed functions. Use a local companion for additional transports.
- Run [QA suites](docs/qa.md), replay saved failures, evaluate repeated
  attempts and validate proposed changes against protected tests.
- Explore the [coding agent](examples/coding_agent/tools.sd),
  [single-file editor](examples/local_editor/tools.sd) and
  [native applications](examples/flagship/).

### Scope and limitations

The source build targets Linux x86-64 and Apple Silicon macOS. The
[direct backend](docs/backends.md) handles a subset of programs. Inspect the
selected backend and fallback field in the build report. Use LLVM for
optimized releases. The local protocol implementations cover the
[documented subsets](docs/agent-tools.md#protocol-coverage). Use trusted
callers and an isolated environment for unfamiliar code.

Syntax, APIs and file formats may change during the alpha. Historical
benchmark records predate this release and describe earlier builds.
