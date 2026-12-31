# Changelog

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
