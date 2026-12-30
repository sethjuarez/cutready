# CutReady — Copilot Project Instructions

## What Is CutReady

CutReady is a **desktop application** for product demo video production. Users create structured demo plans (sketches) with planning tables and reference screenshots, optionally record a rough demo walkthrough, then an AI agent refines it into a production-ready script. Automation replays the polished demo while the user reads a teleprompter. Output is an organized folder with lossless video, clean audio, and an FCPXML timeline ready for DaVinci Resolve.

## Core Philosophy

- **Sketch-first**: The primary entry point is authoring a structured plan (sketch) with sections, planning tables, screenshots, and optional visuals. The sketch guides the recording and evolves through the workflow.
- **Record-first (alternative)**: Users can jump straight into recording without a sketch.
- **Agentic refinement**: AI cleans accidental clicks, stabilizes selectors, drafts narration, estimates timing, suggests animations, and generates framing visuals.
- **Self-healing replay**: When UI changes break a replay action, the agent auto-heals the selector.
- **Edit-ready output**: FCPXML 1.9 timeline with video, narration, system audio, and animations on separate tracks.

## Data Model

CutReady uses a **Storyboard → Sketch** hierarchy:

- **Sketch** (`.sk` files): A scene with title, description, and a planning table. Each planning table row has a stable `id` plus Time, Narrative, Actions, Screenshot, and an optional Visual (Elucim DSL JSON stored externally in `.cutready/visuals/`).
- **Storyboard** (`.sb` files): Sequences sketches with optional named sections. References sketches by path.
- **Notes** (`.md` files): Markdown documents for planning, context, and AI-generated content.
- **Agent state and memory** (`.git/cutready/agent-state.db`, or `<gitdir>/cutready/<folder rel path>/agent-state.db` in hybrid projects): Local SQLite runtime state for chat/run trajectories, checkpoints, resume context, verification, and agent recall memory. The Runs tab is the curated UI; the database inspector is the raw/debug view. Legacy `.git/cutready/memory.json` and `.cutready/memory.json` files migrate into this DB and should not dirty snapshots.
- **Legacy sessions** (`.chats/` directory): Old JSON chat session files. Keep readable for backward compatibility, but do not write new chat exhaust there or include it in snapshots.

## Project Storage

Projects are **portable folders**. A CutReady project IS a user-chosen folder:

```text
my-demo-project/
├── intro.sk                    # Sketch files (JSON)
├── setup-walkthrough.sk
├── demo-storyboard.sb          # Storyboard files (JSON)
├── planning-notes.md           # Markdown notes
├── screenshots/                # Captured screenshots (PNG/JPEG)
├── .cutready/                  # CutReady metadata
│   ├── visuals/                # Elucim DSL visual JSON files
│   └── settings.json           # Per-project settings
└── .git/                       # Git versioning + local CutReady runtime state
    └── cutready/
        └── agent-state.db      # Local agent run/chat trajectory and recall memory DB
```

- No central project registry — projects are opened by folder path.
- Recent projects stored via `tauri-plugin-store` in app data.
- All user-provided relative paths go through `project::safe_resolve()` to prevent path traversal.
- Agent runtime state is local by default under `.git/cutready/` so normal chat activity does not dirty the project. Accepted AI outputs should be written into versioned sketches, storyboards, notes, or visuals.

### Hybrid projects (CutReady folder inside a code repo)

```text
contoso-app/                    # Developer's code repo (owned by git, not Draftline)
├── src/ ...
├── cutready/                   # CutReady project folder — no .git/ of its own
│   ├── intro.sk
│   └── .cutready/
└── .git/
    └── cutready/cutready/      # <gitdir>/cutready/<folder rel path>/
        └── agent-state.db
```

- Detected when the folder has no own `.git/` and git discovery finds an enclosing repo. Draftline is a guest; developers keep using plain git / Copilot.
- A committed root `.draftline` file names the managed folder. New variations live in the `cutready/` branch namespace; saves land on the checked-out branch, and Send from any other branch starts a `cutready/` branch at HEAD without carrying a developer's unpushed commits.
- Send = **Send for review**: push `cutready/<slug>` (no force) and open/reuse a GitHub PR (`engine/github_pull_requests.rs`). Direct publish is refused. **Get updates from \<base\>** merges base in; conflicts outside the folder return `merge_needs_developer`.
- No squash, history cleanup/compaction, or milestone Send exists; standalone Send is a plain push of saves.

## Tech Stack

| Layer | Technology | Notes |
| --- | --- | --- |
| Desktop framework | **Tauri v2** | Frameless window, Rust backend, web frontend |
| Frontend | **React 19 + TypeScript** | Vite 6 bundler, Tailwind CSS 3.4 |
| Backend | **Rust** (2021 edition) | Async via Tokio, native Windows API via windows-rs |
| State management | **Zustand** | appStore, toastStore, updateStore |
| Drag-and-drop | **dnd-kit** | Sketch reordering in storyboards, tab reordering |
| Versioning | **Draftline** 0.16.0 (crates.io; `@draftline/client` 0.11.0) | Content versioning, collaboration, branch graph helpers, sync, merge, hybrid repo coexistence |
| Screen recording | **FFmpeg** (sidecar) | FFV1 lossless codec in MKV, multi-track audio |
| Browser automation | **Playwright** (Node.js sidecar) | Headful browser observation and replay automation |
| LLM | **Microsoft Foundry** | Chat Completions + Responses API, multi-agent system |
| Visuals | **Elucim DSL** (`@elucim/dsl`) | SVG-based framing visuals with semantic color tokens |
| Word export | **Quilldown** (Rust) | Markdown → .docx for sketches/storyboards/notes; images validated via `safe_resolve` |
| History graph | **@draftline/react** | Version graph in the History tab (lazy-loaded) |
| Timeline export | **FCPXML 1.9** | Multi-track, markers, DaVinci Resolve 17+ compatible |
| Docs site | **Astro Starlight** | Published at `https://cutready.io` |
| Versioning | **release-please** | Conventional Commits → automated semver + CHANGELOG |

## Source Structure

```text
cutready/
├── docs/                          # Astro Starlight docs site + north star docs
├── extensions/cutready-canvas/    # GitHub Copilot app canvas: edits via `cutready-cli mcp` only (ADR 0005)
├── playwright-sidecar/            # Playwright Node.js sidecar for browser automation
├── scripts/                       # Build/release helper scripts
├── src/                           # React + TypeScript frontend
│   ├── main.tsx                   # Entry point (Geist Sans font, devMock detection)
│   ├── devMock.ts                 # Web shim — fakes Tauri backend for browser testing
│   ├── index.css                  # CSS variables, theme tokens, global styles
│   ├── App.tsx                    # Root component
│   ├── hooks/                     # useTheme, useSettings, useGlobalHotkeys, useDiagnostics
│   ├── stores/                    # Zustand: appStore, toastStore, updateStore
│   ├── services/                  # auditaur, commandRegistry, richPaste
│   ├── utils/                     # exportToWord
│   ├── types/                     # project.ts, sketch.ts, recording.ts
│   ├── test/                      # Vitest unit tests
│   └── components/                # 40+ React components (see below)
├── src-tauri/                     # Rust / Tauri backend
│   ├── Cargo.toml
│   ├── tauri.conf.json
│   ├── capabilities/default.json  # Tauri permission capabilities
│   └── src/
│       ├── lib.rs                 # Tauri command registration + plugin setup
│       ├── commands/              # Tauri command handlers (15 modules)
│       ├── engine/                # Backend engines (12 modules + agent/)
│       ├── models/                # Desktop models: action.rs, script.rs, session.rs (documents live in crates/cutready-core)
│       └── util/                  # screenshot.rs, trace.rs
├── tailwind.config.ts
├── vite.config.ts
├── vitest.config.ts
└── package.json
```

### Key Frontend Components

| Component | Purpose |
| --- | --- |
| AppLayout | VS Code-inspired shell: activity bar, primary sidebar, editor area, secondary panel |
| TitleBar | Frameless window title bar with drag region + window controls |
| Sidebar / StoryboardList | Primary sidebar with project explorer (storyboards, sketches, notes) |
| TabBar | Multi-tab editor with reorderable tabs (dnd-kit) |
| SketchForm / ScriptTable | Sketch editing with 4-column planning table (inline markdown) |
| ChatPanel | AI chat with multi-agent selection, tool call display, markdown rendering |
| HistoryTab | Version history: Timeline (filterable per document) and Graph views, entry actions |
| VisualCell | Elucim DSL visual renderer with semantic color token support |
| CommandPalette | VS Code-style command palette (Ctrl+Shift+P) |
| ScreenCaptureOverlay / CaptureWindow | Screen region/monitor capture |
| NoteEditor / MarkdownEditor | Markdown notes with preview |
| SyncBar / TimelineSelector | Git remote sync and branch/timeline switching |
| MergeConflictPanel | Three-way merge conflict resolution |
| SnapshotDialog / SnapshotDiffPanel | Snapshot naming and diff viewing |

### Key Backend Modules

| Module | Status | Purpose |
| --- | --- | --- |
| engine/project.rs | ✅ Implemented | Folder-based project I/O, safe_resolve(), file scanning |
| crates/cutready-versioning | ✅ Implemented | Draftline-backed versioning facade, content policy, remotes, history, diff, save, restore; no Tauri (`engine/draftline_adapter.rs` is a temporary re-export) |
| crates/cutready-cli | ✅ Implemented | `cutready-cli edit/validate/review/keep/undo/mcp/register`: edits and reviews a project with the app closed through the core write path; MCP handshake and discovery check `CONTRACT_VERSION` |
| commands/draftline.rs | ✅ Implemented | Tauri command wrappers for Draftline context, credentials, events, and collaboration operations |
| engine/github_pull_requests.rs | ✅ Implemented | GitHub `PullRequestProvider` for hybrid Send for review (blocking client; run off the async runtime) |
| engine/agent/ | ✅ Implemented | Multi-agent AI system (Planner, Writer, Editor, Designer) |
| engine/agent/llm.rs | ✅ Implemented | Thin bridge: LlmConfig → agentive providers |
| engine/agent/runner.rs | ✅ Implemented | Agentic loop (delegates to agentive::run) |
| engine/agent/tools.rs | ✅ Implemented | Agent tool definitions (read/write sketches, web fetch, visuals) |
| cutready-core import.rs | ✅ Implemented | .docx/.pdf/.pptx parsing to markdown (host-neutral; images via `Files` port) |
| engine/memory.rs | ✅ Implemented | Agent memory system (core, procedural, archival) |
| engine/recording.rs | 🧪 Experimental | Screen, camera, microphone, and system-audio capture with local-only take storage |
| engine/automation.rs | 🔲 Placeholder | Playwright replay automation |
| engine/animation.rs | ✅ Implemented | Local Elucim frame rendering for video |
| engine/export.rs | ✅ Implemented | Narrated sketch video and storyboard review MP4 (`export/storyboard.rs`) |

## Current Status (v0.9.0)

**Implemented features:**

- VS Code-inspired layout with activity bar, primary/secondary sidebars, multi-tab editor, command palette
- Sketch editor with 4-column planning table, inline markdown, drag-and-drop row reordering
- Storyboard management with sketch sequencing and named sections
- Markdown notes with live preview
- AI chat with 3 built-in agents (Planner, Writer, Editor) + Designer for visuals
- Sparkle (✨) buttons for silent AI improvements on sketches and notes
- Elucim DSL visual generation with semantic color tokens
- Screen capture (region selection or full monitor)
- Git-backed version history with snapshots, branching, merging
- Git remote collaboration (push/pull/fetch via GitHub)
- History tab with a version timeline, per-document filter and Draftline graph
- Document import (.docx, .pdf, .pptx)
- Word export with orientation picker and visual rasterization
- Live presentation and review MP4 from the same storyboard order. Both settle pending document writes first. Review video uses authored row durations and optional attached narration, unlike single-sketch export.
- Auto-updater with update banner
- Feedback system
- Docs site (Astro Starlight) published at `https://cutready.io`
- Experimental screen/camera/audio recording behind the Recording feature flag
- E2E confidence drill via Auditaur against the real Tauri app

**Not yet implemented:** Automation replay, FCPXML export.

## Design Decisions

- **Frameless window**: `decorations: false` with custom TitleBar (drag region + window controls).
- **VS Code-inspired layout**: Activity bar → primary sidebar → editor area → secondary panel.
- **Theme**: CSS custom properties in `:root` / `.dark`, toggled by `.dark` class on `<html>`. Three modes: light, dark, system. Persisted in `localStorage` key `cutready-theme`.
- **Color palette**: Warm, soft tones (not cold zinc). Dark: warm browns (#2b2926). Light: warm off-whites (#faf9f7).
- **Color architecture**: All colors flow through CSS variables. Components use `var(--color-*)` or Tailwind tokens — never hardcoded color classes.
- **Accent color**: Soft purple/violet (light: #6b5ce7, dark: #a49afa). Purple is the brand color.
- **Font**: Geist Sans via `@fontsource/geist-sans` (400, 500, 600). Letter-spacing: -0.011em.
- **IPC**: Tauri Commands for request/response, Channels for streaming, Events for broadcasts.
- **Events over polling**: Prefer event-driven patterns (callbacks, `visibilitychange`, Tauri events) over `setInterval`/`setTimeout` polling. Polling timers prevent Windows from sleeping and waste CPU. When polling is unavoidable (e.g., no push mechanism exists), gate the interval on `document.visibilitychange` so it pauses when the app is minimized or the screen is locked.
- **Headless processes**: ALL subprocess spawns (`Command::new`) on Windows MUST include `creation_flags(0x08000000)` (`CREATE_NO_WINDOW`) to prevent console windows from flashing. This applies to CutReady's own code AND any SDK/library forks we maintain. Wrap the flag in `#[cfg(target_os = "windows")]` for cross-platform compatibility.
- **LLM routing**: Auto-routes codex/pro models to Responses API, others to Chat Completions. Detection in `llm.rs`.
- **Path safety**: All user-provided paths go through `safe_resolve()` before filesystem access.
- **Web shim**: `devMock.ts` activated when `import.meta.env.DEV && !__TAURI_INTERNALS__`. Enables browser development without the Tauri shell; use Auditaur drills for E2E confidence.
- **Command palette**: Ctrl+Shift+P — commands registered via `commandRegistry.registerMany()` in AppLayout.

## Shared Agentive Crate

The LLM engine (`src-tauri/src/engine/agent/llm.rs` + `runner.rs`) should be migrated to use the shared **agentive** crate at `D:\projects\agentive` (GitHub: `sethjuarez/agentive`).

### What agentive provides

- `Provider` trait with `OpenAiProvider`, `AnthropicProvider`, `ResponsesProvider`
- `AuthStrategy` enum — `ApiKey`, `Bearer`, `Dynamic(Arc<dyn Fn() -> String>)` for Entra/Foundry tokens
- `run()` agentic loop with streaming, tool execution, retries, cancellation, guardrails, steering
- Core types: `ChatMessage`, `ToolCall`, `ToolResult`, `ChatEvent`, `Usage`
- SSE parser hardened against UTF-8 edge cases
- Context window trimming
- 117 tests including live integration against OpenAI, Azure OpenAI, and Anthropic

### Migration plan

1. Add `agentive` as a git dependency in `src-tauri/Cargo.toml`
2. Replace `LlmClient` / `LlmProvider` with agentive's `OpenAiProvider` / `ResponsesProvider`
3. Replace local chat/message/tool types with `agentive::types::*`
4. Replace the custom runner loop with agentive's `run()` + `RunnerEvent` stream
5. Wire `AuthStrategy::Dynamic` with the existing `azure_auth.rs` token refresh
6. Keep `azure_auth.rs` — OAuth/PKCE/device-code flows are app-specific UX
7. Keep `tools.rs` — sketch/storyboard/web tools are app-specific
8. Keep `web.rs` — web fetch tool implementation
9. Map agentive `RunnerEvent` to existing `AgentEvent` for Tauri channel streaming

### What stays app-specific

- ~~`azure_auth.rs`~~ — **Migrating to agentive** as `azure_oauth` module. OAuth protocol logic (PKCE, token exchange, refresh, device code) is now shared. CutReady keeps only the Tauri command wrappers (`azure_browser_auth_start`, `azure_browser_auth_complete`, `azure_token_refresh`) and the `PendingBrowserAuth` state.
- `tools.rs` — domain tools (read/write sketches, web fetch, visuals, image encoding)
- `web.rs` — web page fetching for agent tools
- `runner.rs` agent orchestration (Planner/Writer/Editor/Designer routing) — may wrap agentive's `run()`
- `engine/memory.rs` — agent memory system (core, procedural, archival)

### TODO: CutReady agentive migration

After the agentive `azure_oauth` module lands, CutReady's migration should also:

- Replace `engine/agent/azure_auth.rs` internals with calls to `agentive::azure_oauth::*`
- Keep the Tauri command wrappers in `commands/agent.rs` (they call agentive functions)
- Replace `LlmClient` / `LlmProvider` with agentive providers (per migration plan above)

## Testing & Validation

- **Gate**: `npm run check` = `check:frontend` (file-budget and raw-`invoke` ratchets, tsc, contract typecheck, Vitest) + `check:rust` (core, document-write and CLI-output guards, clippy, `cargo test --workspace --locked`) + `check:canvas` (`node --test` canvas tests against the real `cutready-cli`) + `check:sidecar` (`node --test` sidecar tests; needs `npm ci --prefix playwright-sidecar`). `.github/workflows/ci.yml` runs the same scripts on every pull request.
- **Ratchets**: `scripts/file-budgets.json` pins source files over 800 lines at their size and `scripts/ipc-imports.json` caps raw `invoke` calls per file. New files may not exceed 800 lines or import `invoke`. After a split or moving calls into `src/ipc/`, run the script with `--update` to lower them. Raising one is an explicit PR edit.
- **Build**: `npm run build` (tsc + vite)
- **TypeScript check**: `npx tsc --noEmit`
- **Rust tests**: `cargo test --workspace` (from the repo root, covers `src-tauri` plus the `crates/*` harness crates). Use `cargo test -p <crate>` to target one crate.
- **Vitest**: `npx vitest run`
- **Default app validation**: `npm run debug` runs the real Tauri app; debug builds enable Auditaur end-to-end observability for frontend console/errors, Tauri IPC/events, backend traces, and the Tauri-native drive bridge.
- **E2E drills**: suites live in `.auditaur/drills/*.drill.json` and run with `auditaur drill test` (CLI ≥ 0.4.12) against the real Tauri debug app. `.auditaur/config.json` holds the start command and readiness (frontend telemetry + drive bridge).

  | Command | Runs |
  | --- | --- |
  | `npm run test:e2e` | Everything except `@live` (needs a configured LLM provider) and `@human` |
  | `npm run test:e2e:live` | `@live` chat and Prompty provider suites |
  | `npm run test:e2e:human` | `@human` tests with gates (GitHub device flow, Copilot sign-in) |
  | `auditaur drill test <suite> --grep <text>` | One suite or test |

  - Fixtures: setup hooks call `scripts/auditaur-drill-fixture.mjs`, which creates a temp project and appends `CUTREADY_PROJECT=<path>` to `$AUDITAUR_DRILL_ENV_FILE`. Use `"cwd": "${CUTREADY_PROJECT}"` in `run` steps (e.g. `git log`) to inspect it, or assert on saved files with the fixture's `expect-json <file> <js expr over doc>` and `expect-file <file> <absent|exists|text>` (both retry for 5s).
  - Isolation: the app launches once per suite. Give each suite a `beforeEach` of [`clearStorage` (reloads, dropping pending autosaves and UI state) → wait for `explorer-import-menu` → `run` the fixture's `reset` → `clearStorage` → expect a seeded item] so tests don't depend on order; the app reopens the fixture project from `CUTREADY_PROJECT`, and `reset` restores the seeded files, history, branches, remotes, agent-state DB and app stores. On Windows, setup also points `WEBVIEW2_USER_DATA_FOLDER` at a throwaway profile, so `clearStorage` and the remembered last project never reach the user's localStorage. Put heavy-mutation scenarios (versioning, collaboration) in their own `"serial": true` suites. `${ENV}` expands in `fill`/`type` values, `run` args/cwd, dialog `respond` and `paste` text and file paths (CLI 0.4.33).
  - Scenario drills: one user scenario per test, located by role/name, label or `data-testid` (add accessible names in the app rather than CSS selectors), asserting on IPC and saved files rather than layout. In the drive bridge, `press "Tab"` does not move focus and `fill` does not edit CodeMirror; commit fields with Enter and type into CodeMirror with `click` + `type`.
  - Privacy: telemetry assertions only see the current test, so put `expectNoTelemetry` guards in each test after the actions they cover. Commands carrying transcripts, memory, identity, or credentials must be listed in `SENSITIVE_INVOKE_COMMANDS` (`src/services/telemetryPolicy.ts`), which bypasses instrumentation entirely; the payload and error-message hooks omit them too, as defense in depth. Other payloads are recorded as key-redacted summaries; add identity or content fields to `REDACT_KEYS` there. Console bodies from sensitive areas (matched by `SENSITIVE_CONSOLE_PATTERN`) are omitted; other console bodies and uncaught errors are email-scrubbed. `src/test/telemetryPrivacy.test.ts` checks the policy through Auditaur's `recordedPayload`/`recordedErrorMessage`/`recordedConsole`/`recordedError` helpers.
  - Human gates and results: open the `auditaur-drills` canvas (Auditaur Copilot plugin or `auditaur init extension`) to run suites, answer gates on its Progress page, and inspect Trace, Snapshots, and Coverage. Runs are saved under `.auditaur/drill-runs/` (`auditaur drill show`).

- **Human-observable Auditaur startup**: when the user needs to use the app while the agent observes, do not start `npm run debug` directly. Start the app through Auditaur, preferably in a visible terminal canvas when the user wants to watch logs, or in a detached background shell when the agent owns startup:

  ```bash
  npm ci
  auditaur debug --app cutready --active --json run --timeout-seconds 180 -- npm run debug
  ```

  In Copilot CLI, use `bash` with `mode: "async"` and `detach: true` for this command. `auditaur debug run` may report readiness and then the shell may complete; do not assume the app stopped from that notification alone. Verify the child processes and Auditaur readiness with:

  ```bash
  ps -axo pid,ppid,command | grep -E 'target/debug/cutready|tauri dev|vite' | grep -v grep
  auditaur debug --app cutready --active --require-frontend --json status
  ```

  The app is ready only when heartbeat, telemetry database, window, backend telemetry, and frontend telemetry are `ok`. If multiple stale apps exist, always include `--active`, `--latest`, `--session-id`, or `--instance-id` instead of using an ambiguous selector. Use `auditaur drive` without CDP/WebView2 flags because CutReady debug builds enable Auditaur's Tauri-native drive bridge. Use `auditaur logs/errors/ipc/events/traces/timeline/explain --json --session <session-id>` for follow-up investigation.
- **Web shim mode**: `npm run dev` is Vite/devMock only; use it for browser-only docs work, not Tauri IPC/backend/native-window validation. For this user's Auditaur validation, never use Playwright or CDP; use the Tauri-native drive bridge.
- **Docs site**: `cd docs && npm run build`

## Keeping Instructions Current

These instruction files are living documents. **When you notice a pattern repeating** — the user correcting the same mistake, re-explaining a convention, or a new architectural decision becoming established — **update the relevant instruction file and commit the change.** Don't wait for an explicit ask.

Signs an instruction update is needed:

- User corrects the same thing twice (e.g., "don't use that color", "use icons not text buttons").
- A new convention emerges from implementation (e.g., a new data model, a new IPC pattern).
- A section says "planned" or "placeholder" but the feature is now implemented.
- The project structure listing is missing files/modules that exist.

When updating, also use `store_memory` to capture the convention for cross-session recall.

## Key Documentation

- [docs/reference/NORTH_STAR.md](docs/reference/NORTH_STAR.md) — The press release / vision
- [docs/reference/GUIDANCE.md](docs/reference/GUIDANCE.md) — Feature catalog
- [docs/reference/ARCHITECTURE.md](docs/reference/ARCHITECTURE.md) — Technical design
- [docs/adr/README.md](docs/adr/README.md) — Architecture decision records; add a new ADR (never rewrite one) when a core boundary, write path, error envelope or history decision changes
- [docs/reference/DRAFTLINE_SCENARIOS.md](docs/reference/DRAFTLINE_SCENARIOS.md) — Draftline playbook flows mapped to CutReady coverage and gaps; update it when versioning behavior changes
- [User-facing docs site](https://cutready.io) — Astro Starlight
