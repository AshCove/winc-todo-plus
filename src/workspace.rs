use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::config::Config;
use crate::parser::ParsedDoc;

const MAX_SCAN_DEPTH: usize = 12;
const MAX_TODO_FILES: usize = 256;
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
        if !seen.insert(path.clone()) {
            continue;
        }
        if let Some(file) = load_todo_file(&path, roots, config) {
            out.push(file);
        }
    }
}

pub fn load_todo_file(path: &Path, roots: &[PathBuf], config: &Config) -> Option<DiskTodoFile> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_TODO_FILE_BYTES {
        return None;
    }
    let text = fs::read_to_string(path).ok()?;
    let parsed = ParsedDoc::parse(&text, config);
    Some(DiskTodoFile {
        path: path.to_string_lossy().into_owned(),
        display: relative_display(path, roots),
        text,
        parsed,
    })
}

/// Finds an existing todo file in `roots`, or creates a default todo file in the first root.
pub fn find_or_create_default_todo(
    roots: &[PathBuf],
    config: &Config,
    existing: &[DiskTodoFile],
) -> Result<(PathBuf, bool), String> {
    let Some(root) = roots.first() else {
        return Err("No workspace folder is currently open".to_owned());
    };

    // 1. Prefer configured default filename right at workspace root.
    let preferred = root.join(&config.default_file_name);
    if preferred.is_file() {
        return Ok((preferred, false));
    }

    // 2. Otherwise prefer any existing root-level todo file.
    for candidate in ["TODO", "todo.todo", "TODO.todo", "todolist.txt"] {
        let p = root.join(candidate);
        if p.is_file() {
            return Ok((p, false));
        }
    }

    // 3. Otherwise pick the shallowest discovered todo file in the workspace.
    if let Some(first) = existing
        .iter()
        .min_by_key(|f| (f.display.matches('/').count(), f.display.clone()))
    {
        return Ok((PathBuf::from(&first.path), false));
    }

    // 4. Create a new starter TODO file in the workspace root.
    let starter = format!(
        "\nTodo:\n{}{} First task\n",
        config.indentation, config.box_symbol
    );
    fs::write(&preferred, starter)
        .map_err(|e| format!("Failed to create {}: {e}", preferred.display()))?;
    Ok((preferred, true))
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
}
