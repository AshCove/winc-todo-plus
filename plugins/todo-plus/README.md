# Todo++ for Winc

Plain-text `.todo` / `TODO` / `.taskpaper` task manager for [Winc](https://github.com/DEEIX-AI/Winc), combining **Todo+**, **Todo++**, and **Projects+ Todo+** workflows into a single fast native Rust plugin.

## Features

- **Syntax Highlighting**: `.todo`, `.todos`, `.task`, `.tasks`, `.taskpaper`, `TODO`, `todolist.txt` with dimmed done/cancelled bodies and accented symbols/tags.
- **Keyboard Shortcuts** (customizable in **Settings → Plugins → Todo++ → Shortcuts**):
  - `Cmd/Ctrl + Enter` or `Alt + Enter`: Toggle Box (`☐`) with smart indentation inheritance
  - `Ctrl + Option + S` (macOS) / `Alt + S` (Windows/Linux) writes the local time as `@started(YY-MM-DD HH:MM:SS)`. Press again to remove that start. The next start counts from zero. Older minute-only timestamps still work.
  - `Ctrl + Option + D` (macOS) / `Alt + D` (Windows/Linux): Toggle Done (`✔` + `@done(...)` + auto `@lasted(...)`)
  - `Ctrl + Option + C` (macOS) / `Alt + C` (Windows/Linux): Toggle Cancelled (`✘` + `@cancelled(...)`)
  - `Ctrl + Option + A` (macOS) / `Alt + A` (Windows/Linux): Archive finished items under `Archive:` with `@project(...)` (preserves finished parents that still have unfinished subtasks)
  - `Ctrl + Option + Shift + S` (macOS) / `Alt + Shift + S` (Windows/Linux): Sort tasks by priority (`Doing` → `@critical` → `@high`/`@today` → normal → `@low` → done → cancelled)
  - `Ctrl + Option + T` (macOS) / `Alt + Shift + T` (Windows/Linux, in `.todo` files, or via status bar / sidebar / project menu): Open the workspace's `TODO` file (prompts for confirmation before creating one when none exists)
  - `Ctrl + Option + P` (macOS) / `Alt + Shift + P` (Windows/Linux): Open **Todo++ Projects Overview** tab
- **Multi-Level Task Hierarchies**:
  - True multi-level expandable trees in `Files` and `Projects Overview` for both nested `Project:` headers and nested subtasks.
  - Expand an active parent in Doing to see its open subtasks. Starting just a child shows its ancestors for context without increasing the active count.
  - Click a sidebar task or press Enter to jump to its title. For open documents, a brief `◀` marker appears when Winc confirms the caret position. The title stays unselected. Clicking a parent also toggles expansion.
  - A parent shows its own elapsed time when started. Otherwise it shows time across all descendants, counting overlaps once and skipping gaps. Hover over the parent's inline summary for the combined time. Totals are computed from the current document and never written to it.
  - `@doing` only marks a task as active. Time runs from `@started` to `@done`, `@cancelled`, or the current time, including time away from the editor. Only the task's own elapsed time goes into `@lasted`.
  - Inline parent subtask progress rollups (`▶ 5m · 1/4 (25%)`) and status bar progress (`▶ Task (1/4) · 5m`).
  - Configurable parent-child completion linkage (`hierarchy.cascadeDone` and `hierarchy.autoCompleteParent`, both enabled by default), plus **Complete with Subtasks** and **Add Subtask** in the gutter and editor context menus.
- **4-Tab Todo++ Sidebar**: `Doing`, `Critical`, `Files` (full workspace auto-discovery), and `Code` (embedded `// TODO`, `// FIXME`, `// HACK`, `// BUG` scanner with active-file-only filter).
- **Cross-Project Overview Tab**: Bird's-eye view across all your recent local Winc projects (`Projects`, `All Doing`, `All Critical`) with one-click jump or open-in-new-window.
- **Inline Stats, Gutter Menu, Timer & Tag Completion**: Inline project completion & `@est(...)` stats, clickable gutter status menu, live status bar timer, and `@` tag autocomplete.

## Data & Privacy Disclosure

- Winc's `commands` permission allows editor commands. Todo++ uses it only to position the caret via `winc/setSelection`. File access stays scoped to the workspace.

- **Read**: Reads `.todo` / `TODO` / `.taskpaper` files and text source files (for embedded `TODO` comments) inside your open Winc workspace. When you open **Projects Overview** (with the `projects` permission approved), it reads `.todo` files inside local project directories listed by Winc's recent/open projects API.
- **Write**: Modifies only the active `.todo` document in Winc when you trigger an edit action, or creates a starter `TODO` file in the workspace root only after you explicitly confirm creation via `Todo: Open or Create TODO`.
- **Network**: None. This plugin performs zero network requests and never sends any data to external services.
