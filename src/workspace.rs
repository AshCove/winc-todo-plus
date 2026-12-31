use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

use crate::config::Config;
use crate::parser::ParsedDoc;

const MAX_SCAN_DEPTH: usize = 12;
pub const MAX_TODO_FILES: usize = 256;
const MAX_TODO_FILE_BYTES: u64 = 2 * 1024 * 1024;

pub const IGNORED_DIRS: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    ".idea",
    ".vscode",
    ".winc-bin",
    ".venv",
    "venv",
    "__pycache__",
    ".next",
    ".nuxt",
    ".cache",
    ".cargo",
    "node_modules",
    "bower_components",
    "target",
    "dist",
    "build",
    "out",
    "output",
    "_output",
    "release",
    "releases",
    "vendor",
    "third_party",
];

#[derive(Debug, Clone)]
pub struct DiskTodoFile {
    pub path: String,
    pub display: String,
    pub text: String,
    pub parsed: ParsedDoc,
}

/// Lexically normalizes `.` and `..` segments without touching the filesystem.
pub fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp.as_os_str());
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        path.to_path_buf()
    } else {
        out
    }
}

pub fn normalize_path_str(path: &str) -> String {
    normalize_path(Path::new(path))
        .to_string_lossy()
        .into_owned()
}

pub fn is_ignored_dir_name(name: &str) -> bool {
    if IGNORED_DIRS.contains(&name) {
        return true;
    }
    // Skip hidden directories except `.todo` / `.todos` / `.task` / `.tasks`.
    name.starts_with('.') && !matches!(name, ".todo" | ".todos" | ".task" | ".tasks")
}

pub fn is_todo_file(path: &Path) -> bool {
    let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if file_name == "TODO" || file_name.eq_ignore_ascii_case("todolist.txt") {
        return true;
    }
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "todo" | "todos" | "task" | "tasks" | "taskpaper"
    )
}

pub fn relative_display(path: &Path, roots: &[PathBuf]) -> String {
    for root in roots {
        if let Ok(rel) = path.strip_prefix(root) {
            let text = rel.to_string_lossy().replace('\\', "/");
            if !text.is_empty() {
                if roots.len() > 1
                    && let Some(root_name) = root.file_name().and_then(|n| n.to_str())
                {
                    return format!("{root_name}/{text}");
                }
                return text;
            }
        }
    }
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

pub fn scan_todo_files(roots: &[PathBuf], config: &Config) -> Vec<DiskTodoFile> {
    let mut results = Vec::new();
    let mut seen = HashSet::new();

    for root in roots {
        if !root.is_dir() {
            continue;
        }
        walk_todo_dir(root, 0, roots, config, &mut seen, &mut results);
        if results.len() >= MAX_TODO_FILES {
            break;
        }
    }

    results.sort_by(|a, b| a.display.cmp(&b.display));
    results
}

fn walk_todo_dir(
    dir: &Path,
    depth: usize,
    roots: &[PathBuf],
    config: &Config,
    seen: &mut HashSet<PathBuf>,
    out: &mut Vec<DiskTodoFile>,
) {
    if depth > MAX_SCAN_DEPTH || out.len() >= MAX_TODO_FILES {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };

    let mut children: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .collect();
    children.sort();

    for path in children {
        if out.len() >= MAX_TODO_FILES {
            return;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            if let Some(name) = path.file_name().and_then(|n| n.to_str())
                && !is_ignored_dir_name(name)
            {
                walk_todo_dir(&path, depth + 1, roots, config, seen, out);
            }
            continue;
        }
        if !meta.is_file() || meta.len() > MAX_TODO_FILE_BYTES || !is_todo_file(&path) {
            continue;
        }
        let normalized = normalize_path(&path);
        if !seen.insert(normalized.clone()) {
            continue;
        }
        if let Some(file) = load_todo_file(&normalized, roots, config) {
            out.push(file);
        }
    }
}

pub fn load_todo_file(path: &Path, roots: &[PathBuf], config: &Config) -> Option<DiskTodoFile> {
    let normalized = normalize_path(path);
    let meta = fs::metadata(&normalized).ok()?;
    if !meta.is_file() || meta.len() > MAX_TODO_FILE_BYTES {
        return None;
    }
    let text = fs::read_to_string(&normalized).ok()?;
    let parsed = ParsedDoc::parse(&text, config);
    Some(DiskTodoFile {
        path: normalized.to_string_lossy().into_owned(),
        display: relative_display(&normalized, roots),
        text,
        parsed,
    })
}

fn sanitize_default_file_name(name: &str) -> Result<&str, String> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains('/')
        || trimmed.contains('\\')
    {
        return Err(format!("Invalid default todo file name: {name:?}"));
    }
    let mut comps = Path::new(trimmed).components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => Ok(trimmed),
        _ => Err(format!("Invalid default todo file name: {name:?}")),
    }
}

/// Finds an existing todo file inside `roots` without creating any file on disk.
pub fn find_existing_todo(
    roots: &[PathBuf],
    config: &Config,
    existing: &[DiskTodoFile],
) -> Option<PathBuf> {
    let root = roots.first()?;

    // 1. Prefer configured default filename right at workspace root.
    if let Ok(file_name) = sanitize_default_file_name(&config.default_file_name) {
        let preferred = normalize_path(&root.join(file_name));
        if preferred.is_file() {
            return Some(preferred);
        }
    }

    // 2. Otherwise prefer any existing root-level todo file.
    for candidate in ["TODO", "todo.todo", "TODO.todo", "todolist.txt"] {
        let p = normalize_path(&root.join(candidate));
        if p.is_file() {
            return Some(p);
        }
    }

    // 3. Otherwise pick the shallowest discovered todo file that belongs to current `roots` and still exists.
    existing
        .iter()
        .filter(|f| {
            let p = normalize_path(Path::new(&f.path));
            p.is_file() && roots.iter().any(|r| p.starts_with(normalize_path(r)))
        })
        .min_by_key(|f| (f.display.matches('/').count(), f.display.clone()))
        .map(|first| normalize_path(Path::new(&first.path)))
}

/// Returns the target path for creating a starter TODO file in the workspace root (does not write).
pub fn default_todo_target(roots: &[PathBuf], config: &Config) -> Result<PathBuf, String> {
    let Some(root) = roots.first() else {
        return Err("No workspace folder is currently open".to_owned());
    };
    let file_name = sanitize_default_file_name(&config.default_file_name)?;
    Ok(normalize_path(&root.join(file_name)))
}

/// Atomically creates a starter TODO file at `path` using `create_new(true)`.
/// Returns `Ok(true)` if newly created, `Ok(false)` if a regular file already existed.
/// Refuses to overwrite or follow symlinks/non-regular targets.
pub fn create_default_todo(path: &Path, config: &Config) -> Result<bool, String> {
    let starter = format!(
        "\nTodo:\n{}{} First task\n",
        config.indentation, config.box_symbol
    );
    match OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(mut file) => {
            file.write_all(starter.as_bytes())
                .map_err(|e| format!("Failed to write {}: {e}", path.display()))?;
            Ok(true)
        }
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            let meta = fs::symlink_metadata(path)
                .map_err(|e| format!("Failed to inspect {}: {e}", path.display()))?;
            if meta.file_type().is_file() {
                Ok(false)
            } else {
                Err(format!(
                    "Refused to create or open non-regular target: {}",
                    path.display()
                ))
            }
        }
        Err(err) => Err(format!("Failed to create {}: {err}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_todo_file_names_and_extensions() {
        assert!(is_todo_file(Path::new("/repo/TODO")));
        assert!(is_todo_file(Path::new("/repo/work.todo")));
        assert!(is_todo_file(Path::new("/repo/sprint.taskpaper")));
        assert!(is_todo_file(Path::new("/repo/todolist.txt")));
        assert!(!is_todo_file(Path::new("/repo/src/main.rs")));
        assert!(!is_todo_file(Path::new("/repo/README.md")));
    }

    #[test]
    fn scans_temp_workspace_skipping_ignored_dirs() {
        let base = std::env::temp_dir().join(format!("winc_todo_ws_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("docs")).unwrap();
        fs::create_dir_all(base.join("node_modules/pkg")).unwrap();

        fs::write(base.join("TODO"), "Root:\n  ☐ Item 1 @critical\n").unwrap();
        fs::write(
            base.join("docs/sprint.todo"),
            "Sprint:\n  ☐ Item 2 @started(26-12-30 10:00)\n",
        )
        .unwrap();
        fs::write(base.join("node_modules/pkg/TODO"), "Ignored:\n  ☐ Noise\n").unwrap();

        let files = scan_todo_files(std::slice::from_ref(&base), &Config::default());
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].display, "TODO");
        assert_eq!(files[1].display, "docs/sprint.todo");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn create_default_todo_is_atomic_and_never_overwrites_or_follows_dangling_symlink() {
        let base =
            std::env::temp_dir().join(format!("winc_todo_create_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let cfg = Config::default();

        // 1. Fresh creation succeeds and writes starter content.
        let target = base.join("TODO");
        assert!(create_default_todo(&target, &cfg).unwrap());
        let original = "Keep:\n  ☐ Important user task\n";
        fs::write(&target, original).unwrap();

        // 2. Existing regular file is NOT overwritten.
        assert!(!create_default_todo(&target, &cfg).unwrap());
        assert_eq!(fs::read_to_string(&target).unwrap(), original);

        // 3. Invalid default file name containing path traversal is rejected.
        let bad_cfg = Config {
            default_file_name: "../escape.todo".to_owned(),
            ..Config::default()
        };
        assert!(default_todo_target(std::slice::from_ref(&base), &bad_cfg).is_err());

        // 4. Dangling symlink must NOT be followed or overwritten (Unix).
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let outside = base.join("outside.txt");
            let link = base.join("LINK_TODO");
            symlink(&outside, &link).unwrap();
            assert!(create_default_todo(&link, &cfg).is_err());
            assert!(!outside.exists());
        }

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn find_existing_todo_ignores_files_outside_current_roots() {
        let base =
            std::env::temp_dir().join(format!("winc_todo_scope_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let ws_a = base.join("ws_a");
        let ws_b = base.join("ws_b");
        fs::create_dir_all(&ws_a).unwrap();
        fs::create_dir_all(&ws_b).unwrap();
        let a_todo = ws_a.join("sample.todo");
        fs::write(&a_todo, "A:\n  ☐ Old workspace task\n").unwrap();

        let cfg = Config::default();
        let stale_disk = vec![load_todo_file(&a_todo, std::slice::from_ref(&ws_a), &cfg).unwrap()];

        assert!(find_existing_todo(std::slice::from_ref(&ws_b), &cfg, &stale_disk).is_none());

        let _ = fs::remove_dir_all(&base);
    }
}
