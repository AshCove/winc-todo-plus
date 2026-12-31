# Changelog

## 0.4.0

- Starting a task records local time to the second. Toggle Start again to clear it. Existing minute-only timestamps remain readable.
- Parents without a start time show combined descendant time, counting overlaps once and excluding gaps. Parents with their own timer keep it and show the combined time in the tooltip. Doing keeps active branches visible even when the parent's start is cleared.
- Fixed sidebar and current-workspace overview clicks so they jump to task text, including repeated clicks on the same row.
- Sidebar and status bar jumps also position the caret in open documents with `winc/setSelection` (requires `commands`). Winc's confirmation triggers a brief arrow on the target task. Failed requests show the line number.
- Multi-level task hierarchy trees: sidebar `Files` and Projects Overview `Projects` now render arbitrarily nested `Project:` sections and multi-level indented subtasks as true expandable trees (safely capped below Winc's depth limit).
- Expandable subtasks in `Doing` / `All Doing`: active (`@started` / `@doing`) parent tasks expand directly to show unfinished descendant subtasks recursively, without duplicating already-nested doing subtasks at the top level.
- Full parent breadcrumbs & subtask progress rollups:
  - Inline decorations on parent tasks show rolled-up subtask completion (`1/4 (25%)`, combined with elapsed time like `▶ 5m · 1/4 (25%)` when active, and a warning when a finished parent still has open subtasks).
  - Status bar active timer includes parent subtask progress (`▶ Parent (1/4) · 5m`).
  - `Doing` and `Critical` items display full parent paths (`Project / Parent / Sub-parent · File`).
- Parent-child state linkage & new menu actions:
  - Added `hierarchy.cascadeDone` setting (default `true`): marking a parent Done also completes all unfinished descendant subtasks in one atomic undoable edit.
  - Added `hierarchy.autoCompleteParent` setting (default `true`): completing or cancelling the last open subtask automatically completes open ancestors up the chain (computing `@lasted` if started, and skipping all-cancelled subtrees).
  - Added **Complete with Subtasks** (`complete-subtree`) and **Add Subtask** (`add-subtask`, auto-detecting the file's indentation step) in the gutter click menu and editor/selection context menu.
- Recursive priority sorting: `Todo: Sort by Priority` now recursively sorts sibling task blocks at every nesting level while keeping `Archive:` untouched.

## 0.3.2

- macOS keybindings: switched letter shortcuts on macOS from `Option+<key>` / `Option+Shift+<key>` to `Ctrl+Option+<key>` (`ctrl+alt+s`, `ctrl+alt+d`, `ctrl+alt+c`, `ctrl+alt+a`, `ctrl+alt+shift+s`, `ctrl+alt+t`, `ctrl+alt+p`) so international macOS keyboard layouts can freely type Option characters (such as `å`, `ą`, `ś`, `ć`). Windows and Linux keep `Alt+<key>` / `Alt+Shift+<key>`.
- Updated gutter menu hints, empty Doing view hint, and README documentation to display platform-accurate shortcuts.

## 0.3.1

- Completion: only provide `@` tag completions when the cursor follows a standalone `@` prefix, and return an explicit replace range covering `@...` so normal words are never modified and `@hi` never becomes `@@high`.
- Performance: update Projects Overview incrementally for only the edited/changed `.todo` file instead of rescanning up to 32 projects on every edit.
- Archive safety: keep finished parent tasks intact when they still have unfinished subtasks so open subtasks never disappear from views.
- Safer `Alt+Shift+T`: scope `Alt+Shift+T` to `.todo` files (keeping status bar, sidebar, and project/folder menu entrypoints global) and prompt via Winc's quick pick before atomically creating a new `TODO` file when none exists.
- Keybindings: switch Archive shortcut from `Shift+Cmd+A` / `Ctrl+Shift+A` to `Alt+A` to avoid overriding built-in Winc keymap shortcuts.
- Code tab clarity: display an explicit truncation notice (and `+` count badge) whenever workspace code scanning stops at the 2,000-file or 500-match limit.

## 0.3.0

- Phase 3: Cross-project bird's-eye overview tab (`Todo++ Projects Overview`, `Alt+Shift+P`, tabBar button) powered by Winc's `winc/getProjects` and `winc/openFolder`, with `Projects`, `All Doing`, and `All Critical` tabs plus hide-empty / hide-finished / open-in-new-window toggles.
- Editor ergonomics: smart indentation inheritance when pressing `Cmd/Ctrl+Enter` or `Alt+Enter` on an empty line, configurable indentation (`2 spaces` / `4 spaces` / `tab`), and `Todo: Sort by Priority` (`Alt+Shift+S`).
- Built-in `--selftest` CLI mode, GitHub Actions CI & 6-target cross-platform release workflow, and `scripts/sync-binaries.py` for Winc Registry publishing.

## 0.2.0

- Phase 2: Full workspace `.todo` file auto-discovery & live file watching (`winc/watchFiles` / `winc/filesChanged`), merging open buffers with unopened workspace files.
- Embedded code comment scanner (`// TODO`, `// FIXME`, `// HACK`, `// BUG`, `# TODO`, `/* TODO */`) with active-file-only toggle and incremental refresh on save.
- Upgraded 4-tab Todo++ sidebar (`Doing` / `Critical` / `Files` / `Code`) with overall completion progress bar, search filter, and show-finished toggle.
- Added `Todo: Open or Create TODO` (`Alt+Shift+T`, sidebar button, and folder/project menu).

## 0.1.0

- Phase 1 MVP: `.todo` syntax highlighting, core shortcuts (`Alt+S`, `Alt+D`, `Alt+C`, `Cmd/Ctrl+Enter`, `Shift+Cmd/Ctrl+A`), `@started`/`@done`/`@lasted` timekeeping, inline project stats, clickable gutter icons, `@` tag completion, status bar active timer, and initial sidebar.
