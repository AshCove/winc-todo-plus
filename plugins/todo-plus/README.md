# Todo++ for Winc

Plain-text `.todo` / `TODO` / `.taskpaper` task manager for [Winc](https://github.com/DEEIX-AI/Winc), combining **Todo+**, **Todo++**, and **Projects+ Todo+** workflows into a single fast native Rust plugin.

## Features

- **Syntax Highlighting**: `.todo`, `.todos`, `.task`, `.tasks`, `.taskpaper`, `TODO`, `todolist.txt` with dimmed done/cancelled bodies and accented symbols/tags.
- **Keyboard Shortcuts** (customizable in **Settings → Plugins → Todo++ → Shortcuts**):
  - `Cmd/Ctrl + Enter` or `Alt + Enter`: Toggle Box (`☐`) with smart indentation inheritance
  - `Ctrl + Option + S` (macOS) / `Alt + S` (Windows/Linux): Toggle Start (`@started(YY-MM-DD HH:MM)`)
  - `Ctrl + Option + D` (macOS) / `Alt + D` (Windows/Linux): Toggle Done (`✔` + `@done(...)` + auto `@lasted(...)`)
  - `Ctrl + Option + C` (macOS) / `Alt + C` (Windows/Linux): Toggle Cancelled (`✘` + `@cancelled(...)`)
  - `Ctrl + Option + A` (macOS) / `Alt + A` (Windows/Linux): Archive finished items under `Archive:` with `@project(...)` (preserves finished parents that still have unfinished subtasks)
  - `Ctrl + Option + Shift + S` (macOS) / `Alt + Shift + S` (Windows/Linux): Sort tasks by priority (`Doing` → `@critical` → `@high`/`@today` → normal → `@low` → done → cancelled)
  - `Ctrl + Option + T` (macOS) / `Alt + Shift + T` (Windows/Linux, in `.todo` files, or via status bar / sidebar / project menu): Open the workspace's `TODO` file (prompts for confirmation before creating one when none exists)
  - `Ctrl + Option + P` (macOS) / `Alt + Shift + P` (Windows/Linux): Open **Todo++ Projects Overview** tab
- **Multi-Level Task Hierarchies**:
  - True multi-level expandable trees in `Files` and `Projects Overview` for both nested `Project:` headers and nested subtasks.
  - Active (`@started` / `@doing`) parent tasks expand in `Doing` / `All Doing` to display unfinished subtasks recursively, with full parent breadcrumbs (`Parent / Sub-parent`) on leaf items.
  - Inline parent subtask progress rollups (`▶ 5m · 1/4 (25%)`) and status bar progress (`▶ Task (1/4) · 5m`).
  - Configurable parent-child completion linkage (`hierarchy.cascadeDone` and `hierarchy.autoCompleteParent`, both enabled by default), plus **Complete with Subtasks** and **Add Subtask** in the gutter and editor context menus.
- **4-Tab Todo++ Sidebar**: `Doing`, `Critical`, `Files` (full workspace auto-discovery), and `Code` (embedded `// TODO`, `// FIXME`, `// HACK`, `// BUG` scanner with active-file-only filter).
- **Cross-Project Overview Tab**: Bird's-eye view across all your recent local Winc projects (`Projects`, `All Doing`, `All Critical`) with one-click jump or open-in-new-window.
- **Inline Stats, Gutter Menu, Timer & Tag Completion**: Inline project completion & `@est(...)` stats, clickable gutter status menu, live status bar timer, and `@` tag autocomplete.

## Data & Privacy Disclosure

- **Read**: Reads `.todo` / `TODO` / `.taskpaper` files and text source files (for embedded `TODO` comments) inside your open Winc workspace. When you open **Projects Overview** (with the `projects` permission approved), it reads `.todo` files inside local project directories listed by Winc's recent/open projects API.
- **Write**: Modifies only the active `.todo` document in Winc when you trigger an edit action, or creates a starter `TODO` file in the workspace root only after you explicitly confirm creation via `Todo: Open or Create TODO`.
- **Network**: None. This plugin performs zero network requests and never sends any data to external services.
