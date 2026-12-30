use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::config::Config;
use crate::parser::{ParsedDoc, TaskState};
use crate::workspace::{DiskTodoFile, scan_todo_files};

const MAX_PROJECTS_SCANNED: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectInfo {
    pub path: String,
    pub remote: Option<String>,
    pub name: String,
    pub pinned: bool,
    pub opened_at: Option<u64>,
    pub window: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct ProjectTodoBundle {
    pub project: ProjectInfo,
    pub files: Vec<DiskTodoFile>,
    pub open_count: usize,
    pub done_count: usize,
    pub cancelled_count: usize,
    pub doing_count: usize,
    pub critical_count: usize,
}

impl ProjectTodoBundle {
    pub fn total_count(&self) -> usize {
        self.open_count + self.done_count + self.cancelled_count
    }

    pub fn finished_count(&self) -> usize {
        self.done_count + self.cancelled_count
    }
}

pub fn parse_projects_list(params: &Value) -> Vec<ProjectInfo> {
    let Some(items) = params.get("projects").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Some(path) = item.get("path").and_then(Value::as_str) else {
            continue;
        };
        if path.is_empty() {
            continue;
        }
        let remote = item
            .get("remote")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .filter(|n| !n.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| {
                Path::new(path)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.to_owned())
            });
        let pinned = item.get("pinned").and_then(Value::as_bool).unwrap_or(false);
        let opened_at = item.get("openedAt").and_then(Value::as_u64);
        let window = item.get("window").and_then(Value::as_u64).map(|n| n as u32);
        out.push(ProjectInfo {
            path: path.to_owned(),
            remote,
            name,
            pinned,
            opened_at,
            window,
        });
    }
    out
}

/// Scans local projects reported by Winc's `winc/getProjects`, applying live open-buffer overrides.
pub fn scan_projects_todos(
    projects: &[ProjectInfo],
    config: &Config,
    live_overrides: &HashMap<String, ParsedDoc>,
) -> Vec<ProjectTodoBundle> {
    let mut bundles = Vec::new();

    for project in projects.iter().take(MAX_PROJECTS_SCANNED) {
        if project.remote.is_some() {
            continue;
        }
        let root = PathBuf::from(&project.path);
        if !root.is_dir() {
            continue;
        }

        let mut files = scan_todo_files(&[root], config);
        for file in &mut files {
            if let Some(live) = live_overrides.get(&file.path) {
                file.parsed = live.clone();
            }
        }

        let mut open_count = 0usize;
        let mut done_count = 0usize;
        let mut cancelled_count = 0usize;
        let mut doing_count = 0usize;
        let mut critical_count = 0usize;

        for file in &files {
            for t in file.parsed.tasks() {
                if !t.in_archive {
                    match t.state {
                        TaskState::Open => open_count += 1,
                        TaskState::Done => done_count += 1,
                        TaskState::Cancelled => cancelled_count += 1,
                    }
                    if t.is_doing() {
                        doing_count += 1;
                    }
                    if t.is_critical_unstarted() {
                        critical_count += 1;
                    }
                }
            }
        }

        bundles.push(ProjectTodoBundle {
            project: project.clone(),
            files,
            open_count,
            done_count,
            cancelled_count,
            doing_count,
            critical_count,
        });
    }

    // Sort: pinned first, then currently open windows, then most active doing/open items, then name.
    bundles.sort_by(|a, b| {
        b.project
            .pinned
            .cmp(&a.project.pinned)
            .then_with(|| b.project.window.is_some().cmp(&a.project.window.is_some()))
            .then_with(|| b.doing_count.cmp(&a.doing_count))
            .then_with(|| b.open_count.cmp(&a.open_count))
            .then_with(|| a.project.name.cmp(&b.project.name))
    });

    bundles
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    #[test]
    fn parses_and_scans_multiple_projects() {
        let base = std::env::temp_dir().join(format!("winc_todo_proj_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let p1 = base.join("alpha");
        let p2 = base.join("beta");
        fs::create_dir_all(&p1).unwrap();
        fs::create_dir_all(&p2).unwrap();
        fs::write(
            p1.join("TODO"),
            "Core:\n  ☐ Active work @started(26-12-30 10:00)\n  ✔ Done @done(26-12-30 09:00)\n",
        )
        .unwrap();
        fs::write(p2.join("tasks.todo"), "Ops:\n  ☐ Critical fix @critical\n").unwrap();

        let payload = json!({
            "projects": [
                { "path": p2.to_string_lossy(), "remote": null, "name": "beta", "pinned": false, "window": null },
                { "path": p1.to_string_lossy(), "remote": null, "name": "alpha", "pinned": true, "window": 1 }
            ]
        });
        let list = parse_projects_list(&payload);
        assert_eq!(list.len(), 2);

        let bundles = scan_projects_todos(&list, &Config::default(), &HashMap::new());
        assert_eq!(bundles.len(), 2);
        assert_eq!(bundles[0].project.name, "alpha");
        assert_eq!(bundles[0].doing_count, 1);
        assert_eq!(bundles[0].done_count, 1);
        assert_eq!(bundles[1].project.name, "beta");
        assert_eq!(bundles[1].critical_count, 1);

        let _ = fs::remove_dir_all(&base);
    }
}
