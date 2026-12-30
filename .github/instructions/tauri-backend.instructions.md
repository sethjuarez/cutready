---
name: "Tauri & Rust Backend"
description: "Rust backend conventions, Tauri v2 patterns, and engine architecture for CutReady"
applyTo: "src-tauri/**"
---

# Tauri & Rust Backend Standards

## Framework

- **Tauri v2** — not v1. Use Tauri v2 APIs, command signatures, and plugin system.
- **Rust 2021 edition** with async via **Tokio**.
- Dependencies managed in `src-tauri/Cargo.toml`.
- **Lints**: every crate opts into the root `[workspace.lints]` (`[lints] workspace = true`): `unused_must_use`, clippy `unwrap_used`, `dbg_macro` and `todo` are denied, and `check:rust`/CI run clippy with `-D warnings` (Linux via `check:rust`, plus Windows and macOS jobs for platform `cfg` code). Tests may unwrap (`allow-unwrap-in-tests`; integration-test helpers need `#![allow(clippy::unwrap_used)]`). Clippy reads only the nearest `clippy.toml`, so crate-level ones repeat the root's settings.
- **Background work is named**: start tasks with `crate::util::spawn::spawn_named(name, fut)` and threads with `spawn_thread_named(name, f)`. `src-tauri/clippy.toml` rejects raw `tokio::spawn`, `tauri::async_runtime::spawn` and `std::thread::spawn`.

## Tauri Configuration

- App identifier: `com.cutready.app`
- Main window: 1280×800 default, 800×600 minimum, `shadow: true`. Windows/Linux use `decorations: false` and the React titlebar for deterministic custom chrome. macOS uses `tauri.macos.conf.json` with `decorations: true`, `titleBarStyle: "Overlay"`, `hiddenTitle: true`, and `trafficLightPosition` so AppKit owns the native traffic-light controls.
- Do not let `tauri-plugin-window-state` restore or persist `StateFlags::DECORATIONS`; stale saved state can force macOS back to `decorated: false` and hide native traffic lights.
- If native macOS traffic lights disappear, check the effective runtime decoration state before trying AppKit reparenting. The known failure mode is an old `.window-state.json` value with `"decorated": false`, which overrides the macOS overlay config at launch. The fix is to keep `StateFlags::DECORATIONS` excluded from window-state while leaving size, position, maximized, visible, and fullscreen restore enabled.
- Dev server: Vite on `http://localhost:1420`.
- Frontend dist directory: `../dist` (relative to src-tauri).
- Capabilities defined in `capabilities/default.json`.

## Command Patterns

Tauri commands are the primary IPC mechanism. Follow this pattern:

```rust
#[tauri::command]
async fn command_name(
    param: ParamType,
    state: tauri::State<'_, AppState>,
) -> Result<ReturnType, CmdError> {
    // Implementation
}
```

- Commands go in the `commands/` module (one file per engine domain).
- Commands are thin — they call into `engine/` modules for business logic.
- Return `Result<T, CmdError>` (`commands::CmdError`, the Typra contract type from `contracts/errors.tsp`; see `docs/adr/0003-error-envelope.md`). The frontend receives `{ code, message, details? }`. Use code `command_failed` unless the frontend branches on the failure, then add a named code to the contract. `CmdError::from(string)` / `.map_err(cmd_err)` keeps call sites terse and always yields `command_failed` with the text verbatim, even JSON-shaped text. Only known Draftline boundaries (`ProjectError::Draftline` from opening or initializing a project) lift a serialized envelope, via `CmdError::from_draftline_envelope`. Frontend callers read the text with `commandErrorText(err)` (`src/services/commandErrors.ts`) or branch on `code`, never on the raw string.
- `npm run check:command-errors` (in `check:rust`) caps the `Result<_, String>` commands left per module in `scripts/command-errors.json`. Caps only go down: run `node scripts/check-command-errors.mjs --update` after converting a module. `project.rs` and `agent.rs` are fully converted, including the sign-in/token commands (`command_failed`, text unchanged; typed auth codes are a follow-up).
- Register all commands via `.invoke_handler(tauri::generate_handler![...])` in `lib.rs`.
- List every registered command under `supported` in `src-tauri/commands.json`. When you remove a command, move it to `unsupported` with a reason. `npm run check:commands` fails on any drift, and so does a frontend `invoke("x")` for a command that isn't supported.
- Rust `snake_case` params auto-convert from frontend `camelCase` (e.g., `relativePath` → `relative_path`).

## Path Safety

**CRITICAL**: All user-provided relative paths in Tauri commands must go through `project::safe_resolve()` to prevent path traversal attacks. This function rejects `..` and `Prefix` components and verifies canonical paths when files exist on disk.

## Streaming Data (Channels)

For long-running operations (recording progress, agent streaming, render progress):

```rust
#[tauri::command]
async fn long_operation(
    channel: tauri::ipc::Channel<ProgressPayload>,
) -> Result<(), CmdError> {
    channel.send(ProgressPayload { ... }).map_err(|e| CmdError::from(e.to_string()))?;
    Ok(())
}
```

## Engine Architecture

The backend is organized as independent engines:

| Engine | Module | Status | Responsibility |
| --- | --- | --- | --- |
| Project | `engine/project.rs` | ✅ | Folder-based project I/O, safe_resolve(), file scanning |
| Draftline | `crates/cutready-versioning` (re-exported as `engine::draftline_adapter`) + `commands/draftline.rs` | ✅ | Draftline-backed persistence, history, diff, save, restore, remotes, merge/apply flows |
| GitHub PRs | `engine/github_pull_requests.rs` | ✅ | Draftline `PullRequestProvider` for hybrid Send for review |
| Agent | `engine/agent/` | ✅ | Multi-agent AI system (runner, tools, LLM client) |
| Import | `cutready_core::import` | ✅ | .docx/.pdf/.pptx parsing; `commands/import.rs` wires it to `StdFiles` |
| Memory | `engine/memory.rs` | ✅ | Agent memory system (core, procedural, archival) |
| Recording | `engine/recording.rs` | 🧪 | Experimental screen, camera, microphone, and system-audio capture with local-only take storage |
| Automation | `engine/automation.rs` | 🔲 | Replay actions via Playwright sidecar + windows-rs UIA |
| Interaction | `engine/interaction.rs` | ✅ | Prepare browser sessions and capture user interactions as recorded action traces |
| Animation | `engine/animation.rs` | ✅ | Render Elucim visuals to local frame manifests |
| Export | `engine/export.rs` | ✅ | Shared FFmpeg renderer for narrated sketches and storyboard review MP4s. `export/storyboard.rs` stages the checked sources and publishes only a verified, complete cut. FCPXML is still planned. |

## Agent Architecture

The agent system in `engine/agent/` has these modules:

- **`runner.rs`** — Agent execution loop: processes tool calls, manages context window, handles compaction.
- **`tools.rs`** — Tool definitions the agent can call (list_project_files, read_sketch, set_planning_rows, web_fetch, create_visual, etc.).
- **`llm.rs`** — LLM API client. Auto-routes between Chat Completions API and Responses API based on model name. Handles SSE streaming, token counting, context compaction.
- **`azure_auth.rs`** — Azure/Foundry OAuth device-code flow authentication.
- **`web.rs`** — Web content fetching for agent `#web:` references.
- **`mod.rs`** — Agent type definitions (Planner, Writer, Editor, Designer) with distinct system prompts.

### LLM API Routing

The LLM client auto-routes based on model name:

- Models containing `codex` or ending with `-pro` (gpt-5 family) → **Responses API** (`/openai/v1/responses`)
- All other models → **Chat Completions API** (`/chat/completions`)

This detection and translation happens entirely in `llm.rs`. The runner and frontend are unaware of which API is used.

## Data Models

Document models live in `cutready-core` (`cutready_core::models::sketch`): `Sketch`, `PlanningRow`, `SketchState`, `Storyboard`, `StoryboardItem`, `SketchSummary`, `StoryboardSummary`. Constructors take `now`; core never reads the clock.

Desktop-only models stay in `src-tauri/src/models/`:

- **`action.rs`** — `Action` enum for atomic demo steps (browser and native variants).
- **`script.rs`** — `ProjectView` (the active project state), `ScriptRow`.
- **`session.rs`** — `RecordedSession`, `CapturedAction` for raw recording output.

All models derive `Serialize` + `Deserialize` for JSON IPC and file storage. Use `#[serde(default)]` for backward compatibility on new fields.

## Core and Ports

- `crates/cutready-core` is the host-neutral document core (architecture v3). It reaches the outside world only through the traits in `src/ports/` (`Files`, `Clock`, `Log`, `Lock`, `Secrets`, `OpLogStore`), addresses documents by project-relative paths (`path::project_relative`, as strict as `safe_resolve`), and denies direct `std::fs`, `SystemTime`, `env::var` and `Command` through its `clippy.toml`.
- Core owns the canonical document bytes: `cutready_core::document` (codec, inline-visual migration, port-based `load_*`/`save_*`) and `cutready_core::sketch_edits`, plus `assets` (screenshot/visual reference extract and rewrite), `notes` (note load/save, lock manifest) and `visual_document` (Elucim visual normalization). `engine::project` keeps thin absolute-path shims over the same codec. Golden files in `crates/cutready-core/tests/golden/` pin the bytes from both paths (`tests/goldens.rs` and `src-tauri/src/engine/document_goldens.rs`; regenerate with `UPDATE_GOLDENS=1` only when a unit intends a format change).
- `crates/cutready-desktop-io` holds the desktop port implementations shared by the app, CLI and MCP server, plus the repository lock (`repo_lock`) and the git state dir (`state_dir`).
- `crates/cutready-cli` (binary `cutready-cli`) edits projects with the app closed: `edit`, `validate`, `review`/`keep`/`undo`, `mcp` (stdio), and `register`/`discover` (per-user `cli.json`, see `discovery.rs`). Bump `cutready_contracts::CONTRACT_VERSION` on any change that would make an older peer misread or misapply edits; the MCP handshake refuses mismatched clients. The CLI must not depend on Tauri or the app crate. Every result is a `contracts/cli.tsp` model printed through `output::Output`; never build, serialize or print JSON elsewhere (`check:cli-output` allows only lines marked `// mcp framing`, plus `// plain text` for `--help`/`--version` and stderr diagnostics). `cutready_core::testing` has in-memory fakes for tests.
- `npm run check:core` (part of `check:rust`) rejects Tauri, `windows*`, git2, rusqlite, reqwest, Draftline, the app crate and tokio's `process` feature in core's graph, then runs `cargo check -p cutready-core --target aarch64-apple-ios`. Install the target locally with `rustup target add aarch64-apple-ios`.

## Versioning (Draftline)

- CutReady persistence routes through `cutready_versioning::CutReadyDraftlineAdapter`. The crate takes identity (`cutready_core::identity`) and the write lock (`cutready_core::Lock`, desktop `RepoLock`) as inputs and must not depend on Tauri; do not add app-level `gix`, `git2`, or raw `git` save/restore/diff paths.
- Draftline owns snapshots, branch/variation graph helpers, sync, merge, restore-as-new-save, shelves, and collaboration semantics.
- CutReady owns the content policy: sketches (`.sk`), storyboards (`.sb`), notes (`.md`), `.cutready/projects.json`, `.cutready/visuals`, and `.cutready/screenshots` are versioned content.
- Serialize mutations of Draftline-tracked files with the repository write lock: `engine::write_lock::lock()` (a re-export of `cutready_desktop_io::repo_lock`; or `RepoLock` where a `cutready_core::Lock` is needed). It is a cross-process OS lock at `<gitdir>/cutready/write.lock`, shared by the app, CLI and MCP server, and reentrant on the acquiring thread. `StructureChange::begin` takes it through the `Lock` port and holds it from its pending-file snapshot through its automatic save; a command that already holds a guard passes `guard.into_lock_guard()` to `begin_with_guard`. Guards and `StructureChange` are `!Send`, so never hold them across `.await`. Agent `read_sketch` also needs the lock because legacy visual migration can write. Editors outside CutReady don't take it.
- Keep `.cutready/projects.json` durable and cross-client only: project `path`, `name`, and optional `description`. Do not add local UI state, recent-project timestamps, last-active project, locks, chat/run state, or device-specific settings to it.
- Runtime state such as `.chats`, `.cutready/recordings`, `.cutready/agent-state.db`, `.cutready/memory.json`, and `.cutready/locks.json` is excluded from Draftline snapshots.
- Draftline is pinned to 0.11.0 (crates.io; `@draftline/client` 0.6.0). Version comments are the commit body: save `"Name\n\nComment"` (only the name line is limited to 72 characters). `DraftlineError`, `FolderFix`, and `FolderState` are `#[non_exhaustive]`, so every `match` needs a `_` arm. A git checkout holds one Draftline workspace, named by the committed root `.draftline` file: always open at the project's repo root (standalone) or the CutReady folder (hybrid); never open Draftline at sub-project folders or to probe recent projects. Squash, history cleanup/compaction, and milestone Send were removed; standalone Send is a plain push of saves. Do not reintroduce history rewrites.
- **Hybrid projects**: a project folder with no own `.git/` inside an enclosing repo. Draftline is a guest. Agent state lives at `<gitdir>/cutready/<folder rel path>/`. Variations are limited to the `cutready/` namespace (plus base and current branch); Send is Send for review (push `cutready/<slug>` without force, open/reuse a PR via `github_pull_requests.rs`, which uses a blocking client — call it via `spawn_blocking`). Direct publish is refused; base-update conflicts outside the folder surface as `merge_needs_developer`.

## Visuals Storage

Visuals (Elucim DSL JSON) are stored as external files in `.cutready/visuals/<sha256-12chars>.json`, referenced by relative path on `PlanningRow.visual` (string field). The `write_visual` and `read_visual` commands handle I/O. Legacy inline JSON objects auto-migrate on `read_sketch_with_migration()`.

## Plugin Store

Uses `tauri-plugin-store` v2 API:

- `app.store("file.json")` returns `Arc<Store<R>>` via the `StoreExt` trait.
- `.get()` returns `Option<JsonValue>`, `.set(key, value)`, `.save()`.
- Used for recent projects list and last parent folder.

## Subprocess Spawning (Console Window Prevention)

**CRITICAL**: Every `Command::new()` call on Windows **must** set `CREATE_NO_WINDOW` (`0x08000000`) to prevent console windows from flashing on screen. This applies to all subprocess spawns — `gh`, `node`, `powershell`, `ffmpeg`, etc.

For `std::process::Command`:

```rust
let mut cmd = std::process::Command::new("gh");
cmd.args(["auth", "token"]);
#[cfg(windows)]
{
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
}
```

For `tokio::process::Command`:

```rust
let mut cmd = tokio::process::Command::new("node");
cmd.arg("index.js");
#[cfg(windows)]
cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
```

## Error Handling

- Use `anyhow::Result` for internal engine logic.
- Use `thiserror` for typed error enums per engine.
- Convert to `CmdError` at the Tauri command boundary (internal helpers may keep returning `String`).

## Observability

- Use Auditaur as the backend diagnostics sink via `tauri_plugin_auditaur::tracing_layer()`.
- Keep the `tracing_log::LogTracer` bridge installed so existing `log::*` records flow into Auditaur; initialize the tracing subscriber with `tracing::subscriber::set_global_default()` rather than `SubscriberInitExt::init()` to avoid double-installing the log bridge.
- Filter the Auditaur tracing layer to CutReady/agentive targets plus dependency warnings/errors so framework trace noise does not fill the local session store.
- Commands that should connect frontend `auditaur.invoke()` spans to backend spans should use `#[tauri_plugin_auditaur::auditaur_command(skip_all, err)]`; it wraps `#[tauri::command]` and injects the IPC trace carrier automatically.
- Do not rely on Auditaur's default redaction for IPC result summaries from secret-returning commands. Token commands such as Azure OAuth refresh/complete and GitHub token lookup must either bypass frontend Auditaur invoke instrumentation or return a non-secret envelope; otherwise `resultSummary` can persist credential-shaped values in local diagnostics.
- For app smoke tests, launch the normal Tauri dev command through Auditaur rather than invoking Auditaur as a replacement runtime. Run `npm ci` first when `node_modules` is missing. For repeatable agent-owned validation, run the drill suites with `npm run test:e2e` (or `auditaur drill test <suite>`); see Testing & Validation in `.github/copilot-instructions.md`. `npm run debug` is the real CutReady Tauri app path; `npm run dev` is Vite/devMock only.
- Stale discovery records are common after repeated smoke runs. Use `auditaur sessions --json` / `auditaur apps --json` and query by concrete selector when `--active` is ambiguous: `debug` and `drive` use `--session-id <id>`, while telemetry readers such as `errors`, `ipc`, `logs`, `timeline`, and `explain` use `--session <id>`. Confirm readiness stages (`heartbeat`, `telemetry_database`, `window`, `backend_telemetry`, and `frontend_telemetry`) before reading telemetry. Auditaur drive is Tauri-native in current debug builds, so do not add CDP/WebView2 flags unless explicitly testing a legacy target.
- Keep packaged-release Auditaur capture opt-in. Full diagnostics can be enabled for a launch with `CUTREADY_DIAGNOSTICS=1` or for the next launch via the persisted Settings > Feedback toggle; do not unconditionally call `.allow_release_builds(true)`.

## Key Crates

`tauri`, `tokio`, `serde`/`serde_json`, `reqwest` (LLM API), `draftline` (content versioning and collaboration), `agentive` (LLM providers/agent loop), `quick-xml` (FCPXML), `uuid`, `chrono`, `windows` (native automation), `anyhow`, `thiserror`, `tracing`.
