# winc-todo-plus

A native Rust **code plugin** for [DEEIX-AI/Winc](https://github.com/DEEIX-AI/Winc) implementing **Todo+**, **Todo++**, and **Projects+ Todo+** workflows.

## Quick Start (Local Development)

1. Build the Rust binary, copy it into the plugin bundle, and run Winc's manifest check:

```sh
./scripts/build-dev.sh
```

(Pass `release` for an optimized build: `./scripts/build-dev.sh release`.)

2. Load into Winc:
   - Ensure the **Plugins** module is enabled in Winc Settings.
   - Open **Settings → Plugins → Add Plugin → Load Development Plugin** and select `plugins/todo-plus/`.
   - Review permissions (`process`, `file: workspace`, `edit`, `commands`, `projects`). Todo++ uses `commands` only for `winc/setSelection` when you jump to a task.
3. Open [sample.todo](sample.todo) or click **Todo: Open or Create TODO** in the status bar / sidebar (all shortcuts can be customized in **Settings → Plugins → Todo++ → Shortcuts**):
   - `Cmd+Enter` / `Ctrl+Enter` / `Alt+Enter`: Toggle Box (`☐`) with smart indent inheritance
   - `Ctrl+Option+S` (macOS) / `Alt+S` (Win/Linux): Toggle Start (`@started(...)`)
   - `Ctrl+Option+D` (macOS) / `Alt+D` (Win/Linux): Toggle Done (`✔`, `@done(...)`, auto `@lasted(...)`)
   - `Ctrl+Option+C` (macOS) / `Alt+C` (Win/Linux): Toggle Cancelled (`✘`, `@cancelled(...)`)
   - `Ctrl+Option+A` (macOS) / `Alt+A` (Win/Linux): Archive finished items under `Archive:`
   - `Ctrl+Option+Shift+S` (macOS) / `Alt+Shift+S` (Win/Linux): Sort tasks recursively by priority
   - Gutter & context menu: **Complete with Subtasks** and **Add Subtask** (plus configurable `hierarchy.cascadeDone` and `hierarchy.autoCompleteParent` settings, both enabled by default)
   - `Ctrl+Option+T` (macOS) / `Alt+Shift+T` (Win/Linux): Open workspace `TODO` (in `.todo` files)
   - `Ctrl+Option+P` (macOS) / `Alt+Shift+P` (Win/Linux): Open **Todo++ Projects Overview** tab
   - Type `@` for tag autocomplete (`@critical`, `@high`, `@today`, `@doing`, `@est(...)`)
   - Open the **Todo++** sidebar (`Doing`, `Critical`, `Files`, `Code`)

## Publishing to Winc Registry

See [docs/PUBLISHING.zh-CN.md](docs/PUBLISHING.zh-CN.md) for the complete release & `DEEIX-AI/winc-registry` submission steps.

## Project Structure

- `src/parser.rs`: Plain-text `.todo` parser, indent project tree, `@tags`, and project statistics.
- `src/time_util.rs`: Local timestamp formatting/parsing, `@lasted(...)` math, and `@est(...)` duration parsing.
- `src/actions.rs`: Pure, unit-tested editing commands (Toggle Box/Start/Done/Cancelled, Archive, Sort by Priority).
- `src/workspace.rs`: Workspace `.todo` file auto-discovery, filtering, and default `TODO` creation.
- `src/embedded.rs`: Fast workspace source-code scanner for inline `TODO` / `FIXME` / `HACK` / `BUG` comments.
- `src/projects.rs`: Multi-project scanner integrating with Winc's `winc/getProjects` API.
- `src/decorations.rs`: `winc/setDecorations` (project stats, elapsed time, clickable gutter menu) & `winc/setColors` overlays.
- `src/protocol.rs`: Bidirectional `Content-Length` framed JSON-RPC 2.0 over stdio.
- `src/app.rs`: Stateful plugin controller, file watching, status bar timer, `@` completion, 4-tab sidebar, and Projects Overview tab.
- `plugins/todo-plus/`: Ready-to-load Winc plugin folder (`plugin.json`, `syntax/todo.syntax`, `locales/`).
- `.github/workflows/`: CI (`ci.yml`) and 6-target cross-platform release packaging (`release.yml`).
