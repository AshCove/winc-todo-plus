use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;

use crate::config::Config;
use crate::parser::{ParsedDoc, TaskState};
use crate::workspace::{
    DiskTodoFile, is_ignored_dir_name, is_todo_file, normalize_path, normalize_path_str,
    relative_display, scan_todo_files,
};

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

    pub fn recompute_counts(&mut self) {
        self.open_count = 0;
        self.done_count = 0;
        self.cancelled_count = 0;
        self.doing_count = 0;
        self.critical_count = 0;

        for file in &self.files {
            for t in file.parsed.tasks() {
                if !t.in_archive {
                    match t.state {
                        TaskState::Open => self.open_count += 1,
                        TaskState::Done => self.done_count += 1,
                        TaskState::Cancelled => self.cancelled_count += 1,
                    }
                    if t.is_doing() {
                        self.doing_count += 1;
                    }
                    if t.is_critical_unstarted() {
                        self.critical_count += 1;
                    }
                }
            }
        }
    }
}

pub fn sort_project_bundles(bundles: &mut [ProjectTodoBundle]) {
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
}

pub fn belongs_to_project_todo(project_root: &Path, file_path: &Path) -> bool {
    if !is_todo_file(file_path) {
        return false;
    }
    let Ok(rel) = file_path.strip_prefix(project_root) else {
        return false;
    };
    if let Some(parent) = rel.parent() {
        for comp in parent.components() {
            if let Some(name) = comp.as_os_str().to_str()
                && is_ignored_dir_name(name)
            {
                return false;
            }
        }
    }
    true
}

/// Incrementally updates a single todo file across cached project bundles without scanning disk.
/// Pass `updated = None` when the file was deleted.
pub fn update_project_bundles_file(
    bundles: &mut [ProjectTodoBundle],
    file_path: &str,
    updated: Option<(&str, &ParsedDoc)>,
) -> bool {
    let target = normalize_path(Path::new(file_path));
    let normalized_file = target.to_string_lossy().into_owned();
    let mut changed = false;

    for bundle in bundles.iter_mut() {
        let project_root = normalize_path(Path::new(&bundle.project.path));
        if !target.starts_with(&project_root) {
            continue;
        }
        if let Some((text, parsed)) = updated {
            if let Some(existing) = bundle.files.iter_mut().find(|f| f.path == normalized_file) {
                existing.text = text.to_owned();
                existing.parsed = parsed.clone();
                bundle.recompute_counts();
                changed = true;
            } else if belongs_to_project_todo(&project_root, &target) {
                let display = relative_display(&target, std::slice::from_ref(&project_root));
                bundle.files.push(DiskTodoFile {
                    path: normalized_file.clone(),
                    display,
                    text: text.to_owned(),
                    parsed: parsed.clone(),
                });
                bundle.files.sort_by(|a, b| a.display.cmp(&b.display));
                bundle.recompute_counts();
                changed = true;
            }
        } else {
            let before = bundle.files.len();
            bundle.files.retain(|f| f.path != normalized_file);
            if bundle.files.len() != before {
                bundle.recompute_counts();
                changed = true;
            }
        }
    }

    if changed {
        sort_project_bundles(bundles);
    }
    changed
}

/// Reparses already-cached project bundles purely in memory (e.g., after settings changed).
pub fn reparse_project_bundles(
    bundles: &mut [ProjectTodoBundle],
    config: &Config,
    live_overrides: &HashMap<String, (&str, &ParsedDoc)>,
) {
    for bundle in bundles.iter_mut() {
        for file in &mut bundle.files {
            if let Some((text, parsed)) = live_overrides.get(&file.path) {
                file.text = (*text).to_owned();
                file.parsed = (*parsed).clone();
            } else {
                file.parsed = ParsedDoc::parse(&file.text, config);
            }
        }
        bundle.recompute_counts();
    }
    sort_project_bundles(bundles);
}

/// Reconciles cached bundles with an updated `projects` list, scanning disk only for newly added projects.
pub fn sync_projects_bundles(
    existing: Vec<ProjectTodoBundle>,
    projects: &[ProjectInfo],
    config: &Config,
    live_overrides: &HashMap<String, (&str, &ParsedDoc)>,
) -> Vec<ProjectTodoBundle> {
    let mut cached: HashMap<String, ProjectTodoBundle> = existing
        .into_iter()
        .map(|b| (b.project.path.clone(), b))
        .collect();
    let mut bundles = Vec::new();

    for project in projects.iter().take(MAX_PROJECTS_SCANNED) {
        if project.remote.is_some() {
            continue;
        }
        if let Some(mut bundle) = cached.remove(&project.path) {
            let project_root = normalize_path(Path::new(&project.path));
            bundle.project = project.clone();
            apply_live_overrides_to_files(&project_root, &mut bundle.files, live_overrides);
            bundle.recompute_counts();
            bundles.push(bundle);
            continue;
        }

        if let Some(bundle) = scan_single_project_todos(project, config, live_overrides) {
            bundles.push(bundle);
        }
    }

    sort_project_bundles(&mut bundles);
    bundles
}

fn apply_live_overrides_to_files(
    project_root: &Path,
    files: &mut Vec<DiskTodoFile>,
    live_overrides: &HashMap<String, (&str, &ParsedDoc)>,
) {
    let mut present = std::collections::HashSet::with_capacity(files.len());
    for file in files.iter_mut() {
        present.insert(file.path.clone());
        if let Some((text, parsed)) = live_overrides.get(&file.path) {
            file.text = (*text).to_owned();
            file.parsed = (*parsed).clone();
        }
    }

    let mut added = false;
    for (raw_path, (text, parsed)) in live_overrides {
        let target = normalize_path(Path::new(raw_path));
        let key = target.to_string_lossy().into_owned();
        if present.contains(&key) || !belongs_to_project_todo(project_root, &target) {
            continue;
        }
        present.insert(key.clone());
        files.push(DiskTodoFile {
            path: key,
            display: relative_display(&target, std::slice::from_ref(&project_root.to_path_buf())),
            text: (*text).to_owned(),
            parsed: (*parsed).clone(),
        });
        added = true;
    }
    if added {
        files.sort_by(|a, b| a.display.cmp(&b.display));
    }
}

fn scan_single_project_todos(
    project: &ProjectInfo,
    config: &Config,
    live_overrides: &HashMap<String, (&str, &ParsedDoc)>,
) -> Option<ProjectTodoBundle> {
    let root = normalize_path(Path::new(&project.path));
    if !root.is_dir() {
        return None;
    }

    let mut files = scan_todo_files(std::slice::from_ref(&root), config);
    apply_live_overrides_to_files(&root, &mut files, live_overrides);

    let mut bundle = ProjectTodoBundle {
        project: project.clone(),
        files,
        open_count: 0,
        done_count: 0,
        cancelled_count: 0,
        doing_count: 0,
        critical_count: 0,
    };
    bundle.recompute_counts();
    Some(bundle)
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
        let normalized_path = if remote.is_none() {
            normalize_path_str(path)
        } else {
            path.to_owned()
        };
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .filter(|n| !n.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| {
                Path::new(&normalized_path)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| normalized_path.clone())
            });
        let pinned = item.get("pinned").and_then(Value::as_bool).unwrap_or(false);
        let opened_at = item.get("openedAt").and_then(Value::as_u64);
        let window = item.get("window").and_then(Value::as_u64).map(|n| n as u32);
        out.push(ProjectInfo {
            path: normalized_path,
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
    live_overrides: &HashMap<String, (&str, &ParsedDoc)>,
) -> Vec<ProjectTodoBundle> {
    let mut bundles = Vec::new();

    for project in projects.iter().take(MAX_PROJECTS_SCANNED) {
        if project.remote.is_some() {
            continue;
        }
        if let Some(bundle) = scan_single_project_todos(project, config, live_overrides) {
            bundles.push(bundle);
        }
    }

    sort_project_bundles(&mut bundles);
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

        let mut bundles = scan_projects_todos(&list, &Config::default(), &HashMap::new());
        assert_eq!(bundles.len(), 2);
        assert_eq!(bundles[0].project.name, "alpha");
        assert_eq!(bundles[0].doing_count, 1);
        assert_eq!(bundles[0].done_count, 1);
        assert_eq!(bundles[1].project.name, "beta");
        assert_eq!(bundles[1].critical_count, 1);

        // Incremental single-file update should update only the edited file without scanning disk.
        let edited_path = p2.join("tasks.todo").to_string_lossy().into_owned();
        let edited_text =
            "Ops:\n  ✔ Critical fix @done(26-12-30 11:00)\n  ☐ New task @started(26-12-30 11:05)\n";
        let edited_parsed = ParsedDoc::parse(edited_text, &Config::default());
        assert!(update_project_bundles_file(
            &mut bundles,
            &edited_path,
            Some((edited_text, &edited_parsed)),
        ));
        let beta = bundles.iter().find(|b| b.project.name == "beta").unwrap();
        assert_eq!(beta.critical_count, 0);
        assert_eq!(beta.doing_count, 1);
        assert_eq!(beta.done_count, 1);
        assert_eq!(beta.open_count, 1);

        // Equivalent path with `./` updates the existing entry rather than duplicating it.
        let dot_path = p2
            .join(".")
            .join("tasks.todo")
            .to_string_lossy()
            .into_owned();
        assert!(update_project_bundles_file(
            &mut bundles,
            &dot_path,
            Some((edited_text, &edited_parsed)),
        ));
        let beta_dedup = bundles.iter().find(|b| b.project.name == "beta").unwrap();
        assert_eq!(beta_dedup.files.len(), 1);
        assert_eq!(beta_dedup.doing_count, 1);

        // Deleting a file removes it cleanly from the matching bundle.
        assert!(update_project_bundles_file(&mut bundles, &dot_path, None));
        let beta_after = bundles.iter().find(|b| b.project.name == "beta").unwrap();
        assert!(beta_after.files.is_empty());
        assert_eq!(beta_after.total_count(), 0);

        let _ = fs::remove_dir_all(&base);
    }
}
