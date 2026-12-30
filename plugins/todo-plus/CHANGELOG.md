# Changelog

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
