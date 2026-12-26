# Repository Guidelines

## Project Overview

DFlow is an experimental Rust CLI. It compares two Git snapshots, finds the Python and Rust functions that were added, modified or deleted, and traces their callers through a conservative static call graph. Results go to an interactive TUI, a native GUI (egui), a JSON report (schema v2), or Mermaid/Graphviz DOT source.

Hard invariants:
- **Never build, run or fetch the analyzed project.** All analysis is static, using tree-sitter.
- **Never guess call edges.** A call that can't be resolved stays an explicit unresolved call site with an `unresolved_reason`.
- **Output is deterministic.** The same captured inputs must produce byte-identical output.
- **The analyzed repository is read-only.** Integration tests check that the index, refs, status and file bytes are unchanged after a run.

## Architecture & Data Flow

The project is a Cargo workspace with four crates. `dflow` is the only binary. `dflow-tui` and `dflow-gui` are optional dependencies behind Cargo features.

```mermaid
flowchart LR
  CLI[dflow cli.rs] --> CFG[config::Config::init]
  CLI --> CMP[comparison::Comparison]
  CMP --> GIT[git::capture_comparison]
  GIT --> AN[analysis::extract_snapshot + classify_symbols]
  AN --> LANG[languages::adapters: Python, Rust]
  AN --> GR[graph::build / callers / compare_edges]
  GR --> RS[report::AnalysisSession]
  RS --> JSON[report: schema v2 JSON]
  RS --> DIA[diagram::render: Mermaid/DOT]
  RS --> FG[focused_graph + layout]
  FG --> TUI[dflow-tui]
  FG --> GUI[dflow-gui]
```

Each stage in `crates/dflow-core/src/`:
1. **`config.rs`**: a process-global `OnceLock<Config { include_test }>`. Call `Config::init` once before capturing. `Config::current()` panics if `init` hasn't run. Calling `init` again with a different value returns `Err`.
2. **`comparison.rs`**: `Comparison::Local(Combined | Staged | Unstaged)` or `Comparison::Branch { base, target }`.
   - Combined is HEAD → worktree.
   - Staged is HEAD → index.
   - Unstaged is index → worktree.
3. **`git.rs`**: `capture_comparison` builds a `SnapshotPair` of `CapturedSnapshot`s using git2/libgit2, not the git CLI.
   - Files are stored as `BTreeMap<Vec<u8>, CapturedFile>`, each with a SHA-256 `content_id`.
   - Paths stay raw bytes (`Vec<u8>`). The JSON report writes each path as `{"text":…}` or `{"hex":…}`.
   - Symlinks and submodules are skipped and recorded as diagnostics.
4. **`analysis.rs`**:
   - Discovers source units through each language adapter, then extracts a `ParsedFile` per file.
   - Matches symbols by `(LanguageId, qualified_name, name)` within each `SourceUnitKey`.
   - Computes three length-prefixed SHA-256 fingerprints per symbol: `fingerprint`, `direct_fingerprint` and `non_call_fingerprint`.
5. **`graph.rs`**:
   - Builds a petgraph `StableDiGraph`, resolving calls through `languages::ResolverRegistry`.
   - Node IDs are deterministic: `s-{b|t}-NNNNNN` for symbols and `m-…` for module contexts.
   - `callers` walks incoming edges breadth-first, up to `depth` levels.
   - `compare_edges` produces the v2 `edge_changes`.
6. **`report.rs`**:
   - `AnalysisSession::new` runs the whole pipeline. It drops "modified" changes that are only call retargets already covered by edge changes.
   - `report()` emits `schema_version: 2`.
   - `focused_graph(depth)` is shared by `diagram.rs`, the TUI and the GUI.
7. **`layout.rs`**: groups call cycles with `kosaraju_scc`, assigns columns by call depth and places boxes in character cells. The TUI and GUI share it.

Frontends:
- **TUI** (`crates/dflow-tui/src/`):
  - The event loop is single-threaded. `TerminalGuard` and a panic hook restore the terminal on exit.
  - `watch.rs` re-captures local comparisons on file changes, using notify, an mpsc channel and `try_recv`. Its timings: 150 ms quiet period, 1 s maximum burst, 5 s heartbeat, 750 ms polling fallback.
  - `state.rs` holds the `App` state. `replace_session` keeps the current selection across reloads.
  - `render.rs` draws the frame with ratatui.
- **GUI** (`crates/dflow-gui/src/`):
  - Built on eframe 0.36 with the glow backend.
  - `canvas.rs` is a custom canvas with drag, pan, zoom and fit.
  - The GUI captures once (no live reload). Its only stdout output is one `category: message` line per diagnostic, printed before the window opens.

### Adding a language
1. Implement `LanguageAdapter` (`accepts_source`, `accepts_metadata`, `discover`, `extract`) in `crates/dflow-core/src/languages/<lang>/`. Follow the existing layout: `mod.rs` holds the adapter and tree-sitter extraction, and `resolve.rs` holds the index and resolver.
2. Register the adapter in `languages::adapters()`.
3. Add a `LanguageId` variant in `analysis.rs`.
4. Add a field and a match arm to `ResolverRegistry` in `languages/mod.rs`.
5. Extend the `is_test_path` patterns.
6. If needed, update the language's completeness rule in `report.rs` and add new `UnresolvedReason` values.

## Key Directories

| Path | Purpose |
|---|---|
| `crates/dflow/src/` | Binary: clap CLI (`cli.rs`), output selection and exit codes (`main.rs`) |
| `crates/dflow/tests/` | CLI integration and acceptance tests; `fixtures/{python,rust}` |
| `crates/dflow-core/src/` | The whole analysis pipeline (git, parsing, graph, report, diagram, layout) |
| `crates/dflow-core/src/languages/{python,rust}/` | Language adapters and call resolvers |
| `crates/dflow-tui/src/` | ratatui frontend with live reload |
| `crates/dflow-gui/src/` | egui/eframe frontend |
| `docs/` | Code style, report schemas, validation records, profiling |
| `plan/` | PRD and milestone plans (partly stale, see below) |
| `scripts/validate_tui_pty.py` | PTY smoke test for the TUI |

## Development Commands

Because `default-members = ["crates/dflow"]`, plain `cargo build`, `cargo run` and `cargo test` at the root only cover the `dflow` package. Use `-p <crate>` or `--workspace` to reach the other crates.

```sh
# Run (default features = ["all"] = tui + gui)
cargo run -- local                       # HEAD → worktree; TUI if stdin and stdout are TTYs, else JSON
cargo run -- local --staged              # or --unstaged
cargo run -- branch --base main --target feature
cargo run -- local --format json --depth 2 --include-test
cargo run -- local --format mermaid > impact.mmd     # also: --format dot
cargo run -- --dir ../other-repo local
cargo run --no-default-features -- local --format json              # headless build
cargo run --no-default-features --features tui -- local --render tui
cargo run --no-default-features --features gui -- local --render gui

# Checks expected before finishing a change
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings   # clippy isn't in rust-toolchain.toml; may need `rustup component add clippy`
cargo test --workspace --all-features
```

CLI behavior:
- `--format` and `--render` conflict.
- Asking for a renderer that wasn't compiled in exits 2 with a "rebuild with --features …" message.
- Exit codes: `0` complete, `1` partial analysis or output failure, `2` invalid input or usage error.

Profiling instructions are in `docs/performance-profiling.md` (`cargo flamegraph … --no-default-features`; on macOS this needs Xcode's `xctrace`).

## Code Conventions & Common Patterns

- **Formatting:** `rustfmt.toml` sets `style_edition = "2024"` and `max_width = 100`, on stable rustfmt. `docs/code-style.md` adds rules that rustfmt can't enforce, so check them by hand on new and edited code:
  - Put one blank line between top-level items, and between items inside `impl` and `trait` blocks.
  - Keep doc comments and attributes directly on their item. The separating blank line goes *before* them.
  - Group imports by purpose, with one blank line after the last group.
  - Inside a function, use blank lines to separate distinct steps. No blank line right after `{` or right before `}`.
  - Don't reformat unrelated files just to fix spacing.
- **Errors:**
  - The only thiserror type is `git::CaptureError { Input(String), Analysis(#[source] anyhow::Error) }`, which maps to exit codes 2 and 1. Use anyhow `.with_context` internally.
  - Parsing and analysis never fail. Problems become `Diagnostic` values plus `valid`/`complete` flags, and an incomplete result makes the report partial (exit 1). Keep it that way: don't turn parse problems into errors.
  - The binary prints errors to stderr and calls `process::exit`. The TUI returns `io::Result`.
- **No async, no dependency injection.** Use free functions, the global `Config`, and `Box<dyn LanguageAdapter>` adapters.
- **Determinism:**
  - Use `BTreeMap`/`BTreeSet` and explicit sorting. Never iterate a `HashMap` into output.
  - Report `edges` and `diagnostics` are sorted by their serialized JSON.
- **JSON:** built by hand with `serde_json::json!`. There are no serde derives. Enum names are snake_cased from `Debug`.
- **Naming:**
  - Snapshot roles are `Base`/`Target` (`b`/`t` in IDs).
  - Type prefixes follow the pipeline stage: `Captured*` (git), `Extracted*`/`Parsed*` (analysis), `Snapshot*` (graph).
- **Feature gating:** `main.rs` uses `#[cfg(feature = "tui"/"gui")]`; `cli.rs` uses `cfg!(feature = …)`.
- **Report schema:** see `docs/report-schema-v2.md`. If you change the meaning of a required field or how references work, bump `schema_version` and document the change. Adding an optional field doesn't need a bump. Consumers must keep unknown `unresolved_reason` values.

## Important Files

- `crates/dflow/src/cli.rs`: subcommands, flags, `selected_output`
- `crates/dflow/src/main.rs`: entry point, feature-gated frontends, exit codes
- `crates/dflow-core/src/report.rs`: `AnalysisSession`, the JSON report, `focused_graph`
- `crates/dflow-core/src/languages/mod.rs`: `LanguageAdapter`, `adapters()`, `ResolverRegistry`
- `crates/dflow-core/src/git.rs`: snapshot capture, `CaptureError`
- `crates/dflow-tui/src/lib.rs`: TUI `run`, terminal guard, the `DFLOW_INTERNAL_TUI_FAULT` hook (debug builds only)
- `Cargo.toml`, `crates/dflow/Cargo.toml`: workspace members, `default = ["all"]` features
- `docs/report-schema-v2.md`, `docs/code-style.md`

Stale docs, don't trust them over the code:
- `plan/PRD.md` and `README.md` still describe a single crate.
- `plan/01`, `plan/05` and `plan/06` are marked "Planned", though M1–M6 Mermaid/DOT is implemented. The Zed prototype is still not done.
- `plan/gui/gui-workspace-plan.md` says `default = []`; the actual default is `["all"]`.
- `docs/m5-validation.md` says "JSON v1"; the current schema is v2.

## Runtime/Tooling Preferences

- Rust is pinned to `1.95.0` (`rust-toolchain.toml`, minimal profile plus rustfmt). All crates use edition 2024. The GUI dependencies need Rust 1.95 or newer.
- Use Cargo only; there is no other build system and no CI config.
- Builds need a C compiler for libgit2-sys and the tree-sitter grammars. The default features also build the GUI (eframe with glow, x11 and wayland). Use `--no-default-features` when you only need a headless build.
- Python 3 is used only for `scripts/validate_tui_pty.py`.
- `plan/README.md` says to prefix shell commands with `rtk`. No other repository instruction mentions this; use it only if `rtk` is installed.

## Testing & QA

- **Frameworks:** plain `#[test]` with `assert!`/`assert_eq!`. Dev-dependencies are `tempfile` and `git2`. There is no `assert_cmd`, no `insta`, no snapshot blessing, and no coverage tooling.
- **Integration tests** (`crates/dflow/tests/*.rs`):
  - Each test builds a temp repo with `tempfile::TempDir` and `git2::Repository::init`, commits with `Signature::now("Fixture", …)`, and runs `Command::new(env!("CARGO_BIN_EXE_dflow"))`.
  - Tests assert the exit code, that stderr is empty on success, the parsed JSON (`schema_version == 2`), and that output is identical across runs.
  - Every file copies its own helpers (`write`, `commit`, `run`, `report`, `integrity`/`repo_state`); there's no shared `tests/common` module.
  - No git CLI or network access is needed.
- **Unit tests:** inline `#[cfg(test)] mod tests { use super::*; }` blocks in the dflow-core modules. They call `Config::init(Config { include_test: true })`, and every unit test in one test binary must use that same value. The core tests load fixtures from `crates/dflow/tests/fixtures/` through `include_str!` or `include_bytes!` with relative paths.
- **Fixtures:** expected values must be known independently, for example the hand-written `fixtures/rust/analysis.expected.json`. Never paste the analyzer's own output in as the expected result.
- **Assertions:** check the target symbol and the call location, not just edge counts. Name tests with long snake_case behavior descriptions, e.g. `grouped_aliases_cfg_imports_and_macros_do_not_invent_edges`.
- **Commands:**
  ```sh
  cargo test --workspace --all-features
  cargo test -p dflow-core
  cargo test -p dflow --no-default-features
  cargo test -p dflow --test report_cli          # also: diagram_cli, m4_acceptance, m5_rust_acceptance
  cargo test -p dflow --test m5_rust_acceptance <test_name>
  ```
- **TUI PTY smoke test:** run `cargo build -p dflow --features tui && python3 scripts/validate_tui_pty.py [target/debug/dflow]`.
  - Needs a debug build (for the fault hook), `git` on PATH, and a Unix PTY.
  - Covers navigation keys, resize, partial-analysis exit, terminal restoration after a panic or error, and live reload.
  - Run it after any change to the TUI.
