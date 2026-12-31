use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::thread;
use std::time::{Duration, Instant};

use crate::actions::{TodoAction, apply_action, archive_finished_with_report};
use crate::config::Config;
use crate::decorations::{build_colors, build_decorations};
use crate::embedded::{
    EmbeddedFile, EmbeddedScanResult, MAX_SCANNED_FILES, MAX_TOTAL_MATCHES, read_bounded_code_file,
    scan_text_for_embedded, scan_workspace_embedded, scan_workspace_embedded_cancellable,
    should_scan_code_file,
};
use crate::parser::{LineKind, ParsedDoc, TaskItem, TaskState};
use crate::projects::{
    ProjectInfo, ProjectTodoBundle, belongs_to_project_todo, parse_projects_list,
    reparse_project_bundles, scan_projects_todos, sort_project_bundles, sync_projects_bundles,
    update_project_bundles_file,
};
use crate::protocol::{Host, Incoming};
use crate::time_util::{format_timestamp, now_local, parse_timestamp};
use crate::workspace::{
    DiskTodoFile, MAX_TODO_FILES, create_default_todo, default_todo_target, find_existing_todo,
    is_todo_file, load_todo_file, normalize_path, normalize_path_str, relative_display,
    scan_todo_files,
};

const SIDEBAR_PAGE_ID: &str = "sidebar";
const OVERVIEW_PAGE_ID: &str = "overview";
const STATUS_ID: &str = "todo-timer";
const RPC_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_SIDEBAR_TREE_DEPTH: usize = 24;
const MAX_OVERVIEW_TREE_DEPTH: usize = 20;
const MAX_DOING_TREE_DEPTH: usize = 24;

const WATCH_PATTERNS: &[&str] = &[
    "TODO",
    "**/TODO",
    "todolist.txt",
    "**/todolist.txt",
    "*.todo",
    "**/*.todo",
    "*.todos",
    "**/*.todos",
    "*.task",
    "**/*.task",
    "*.tasks",
    "**/*.tasks",
    "*.taskpaper",
    "**/*.taskpaper",
];

#[derive(Debug, Clone)]
struct TrackedDoc {
    id: u64,
    revision: u64,
    name: String,
    path: Option<String>,
    remote: Option<Value>,
    text: String,
    parsed: ParsedDoc,
}

#[derive(Debug, Clone)]
struct TodoSource {
    key: String,
    display: String,
    path: Option<String>,
    document: Option<u64>,
    is_active: bool,
    parsed: ParsedDoc,
}

impl TodoSource {
    fn jump(&self, line: usize) -> Option<JumpAction> {
        let column = self.parsed.task_column(line);
        if let Some(document) = self.document {
            return Some(JumpAction::Document {
                document,
                line,
                column,
            });
        }
        Some(JumpAction::OpenFile {
            path: self.path.clone()?,
            line,
            column,
        })
    }
}

#[derive(Debug, Clone)]
enum JumpAction {
    Document {
        document: u64,
        line: usize,
        column: usize,
    },
    OpenFile {
        path: String,
        line: usize,
        column: usize,
    },
    OpenFolder {
        path: String,
        remote: Option<String>,
    },
}

#[derive(Debug, Clone, Copy)]
struct JumpMarker {
    document: u64,
    revision: u64,
    line: usize,
    until: Instant,
}

pub struct App {
    host: Host,
    event_tx: Option<Sender<Incoming>>,
    config: Config,
    locale: String,
    workspace_root: Option<PathBuf>,
    extra_folders: Vec<PathBuf>,
    open_docs: HashMap<u64, TrackedDoc>,
    disk_todos: BTreeMap<String, DiskTodoFile>,
    embedded_files: Vec<EmbeddedFile>,
    embedded_truncated_by_files: bool,
    embedded_truncated_by_matches: bool,
    embedded_scan_gen: u64,
    embedded_worker_gen: Option<u64>,
    embedded_scan_cancel: Option<Arc<AtomicBool>>,
    embedded_rescan_queued: bool,
    embedded_dirty: bool,
    embedded_dirty_paths: BTreeSet<PathBuf>,
    embedded_full_scan_count: usize,
    projects_list: Vec<ProjectInfo>,
    projects_bundles: Vec<ProjectTodoBundle>,
    projects_loaded: bool,
    active_doc: Option<u64>,
    active_file_path: Option<String>,
    pending_create_pick: Option<(u64, PathBuf)>,
    sidebar_open: bool,
    sidebar_tab: usize,
    overview_open: bool,
    overview_tab: usize,
    filter_query: String,
    overview_filter: String,
    show_finished_in_files: bool,
    embedded_active_only: bool,
    overview_hide_empty: bool,
    overview_hide_done: bool,
    overview_open_new_window: bool,
    sidebar_targets: HashMap<String, JumpAction>,
    overview_targets: HashMap<String, JumpAction>,
    status_target: Option<JumpAction>,
    pending_jump: Option<(u64, JumpMarker)>,
    jump_marker: Option<JumpMarker>,
    next_timer_refresh: Instant,
}

impl App {
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn new(host: Host) -> Self {
        Self::create(host, None)
    }

    pub fn with_event_tx(host: Host, tx: Sender<Incoming>) -> Self {
        Self::create(host, Some(tx))
    }

    fn create(host: Host, event_tx: Option<Sender<Incoming>>) -> Self {
        let config = Config::default();
        let show_finished_in_files = config.files_show_finished;
        let overview_hide_empty = config.projects_hide_empty;
        let overview_hide_done = config.projects_hide_done;
        let overview_open_new_window = config.projects_open_new_window;
        Self {
            host,
            event_tx,
            config,
            locale: "en-US".to_owned(),
            workspace_root: None,
            extra_folders: Vec::new(),
            open_docs: HashMap::new(),
            disk_todos: BTreeMap::new(),
            embedded_files: Vec::new(),
            embedded_truncated_by_files: false,
            embedded_truncated_by_matches: false,
            embedded_scan_gen: 0,
            embedded_worker_gen: None,
            embedded_scan_cancel: None,
            embedded_rescan_queued: false,
            embedded_dirty: false,
            embedded_dirty_paths: BTreeSet::new(),
            embedded_full_scan_count: 0,
            projects_list: Vec::new(),
            projects_bundles: Vec::new(),
            projects_loaded: false,
            active_doc: None,
            active_file_path: None,
            pending_create_pick: None,
            sidebar_open: false,
            sidebar_tab: 0,
            overview_open: false,
            overview_tab: 0,
            filter_query: String::new(),
            overview_filter: String::new(),
            show_finished_in_files,
            embedded_active_only: false,
            overview_hide_empty,
            overview_hide_done,
            overview_open_new_window,
            sidebar_targets: HashMap::new(),
            overview_targets: HashMap::new(),
            status_target: None,
            pending_jump: None,
            jump_marker: None,
            next_timer_refresh: Instant::now(),
        }
    }

    fn is_zh(&self) -> bool {
        self.locale.to_ascii_lowercase().starts_with("zh")
    }

    fn workspace_roots(&self) -> Vec<PathBuf> {
        let mut roots = Vec::new();
        if let Some(root) = &self.workspace_root {
            roots.push(root.clone());
        }
        for folder in &self.extra_folders {
            if !roots.contains(folder) {
                roots.push(folder.clone());
            }
        }
        roots
    }

    fn is_in_current_workspace(&self, path: &str) -> bool {
        let p = normalize_path(Path::new(path));
        self.workspace_roots()
            .iter()
            .any(|root| p.starts_with(normalize_path(root)))
    }

    pub fn handle_notification(&mut self, method: &str, params: Value) {
        match method {
            "winc/initialize" => self.on_initialize(&params),
            "winc/settingsChanged" => self.on_settings_changed(&params),
            "winc/workspaceChanged" => self.on_workspace_changed(&params),
            "winc/foldersChanged" => self.on_folders_changed(&params),
            "winc/projectsChanged" => self.on_projects_changed(&params),
            "winc/filesChanged" => self.on_files_changed(&params),
            "winc/documentOpened" => self.on_document_opened(&params),
            "winc/documentChanged" => self.on_document_changed(&params),
            "winc/documentClosed" => self.on_document_closed(&params),
            "winc/documentSaved" => self.on_document_saved(&params),
            "winc/activeEditorChanged" => self.on_active_editor_changed(&params),
            "winc/action" => self.on_action(&params),
            "winc/decorationClicked" => self.on_decoration_clicked(&params),
            "winc/statusClicked" => self.on_status_clicked(&params),
            "winc/pageOpened" => self.on_page_opened(&params),
            "winc/pageClosed" => self.on_page_closed(&params),
            "winc/change" => self.on_page_change(&params),
            "winc/input" => self.on_page_input(&params),
            "winc/click" => self.on_page_click(&params),
            _ => {}
        }
    }

    pub fn handle_request(&mut self, id: Value, method: &str, params: Value) {
        match method {
            "winc/completion" => {
                let result = self.on_completion(&params);
                self.host.respond(id, result);
            }
            _ => {
                self.host
                    .respond_error(id, -32601, &format!("unsupported method: {method}"));
            }
        }
    }

    pub fn handle_response(&mut self, id: u64, result: Option<Value>, error: Option<Value>) {
        if let Some((request, marker)) = self.pending_jump
            && request == id
        {
            self.pending_jump = None;
            if self
                .open_docs
                .get(&marker.document)
                .is_some_and(|d| d.revision == marker.revision)
            {
                if result.as_ref().and_then(|v| v["applied"].as_bool()) == Some(true) {
                    self.jump_marker = Some(JumpMarker {
                        until: Instant::now() + Duration::from_millis(1500),
                        ..marker
                    });
                    self.push_doc_decorations(marker.document);
                } else {
                    self.jump_warning(
                        marker.line,
                        error.as_ref().and_then(|e| e["code"].as_i64()) == Some(-32010),
                    );
                }
            }
            return;
        }
        let Some((pending_id, target_path)) = self.pending_create_pick.take() else {
            return;
        };
        if pending_id != id {
            self.pending_create_pick = Some((pending_id, target_path));
            return;
        }
        if let Some(err) = error {
            let is_busy = err.get("code").and_then(Value::as_i64) == Some(-32008);
            self.host.notify(
                "winc/notify",
                json!({
                    "message": if is_busy {
                        if self.is_zh() {
                            "当前已有其他面板或输入框打开，请关闭后重试"
                        } else {
                            "Another picker or dialog is currently open; close it and try again"
                        }
                    } else if self.is_zh() {
                        "当前工作区未找到 TODO 文件"
                    } else {
                        "No TODO file found in workspace"
                    }
                }),
            );
            return;
        }
        let picked = result
            .as_ref()
            .and_then(|v| v.get("index"))
            .and_then(Value::as_u64);
        if picked != Some(0) {
            return;
        }

        let roots = self.workspace_roots();
        let target_str = target_path.to_string_lossy().into_owned();
        if !self.is_in_current_workspace(&target_str) {
            return;
        }
        let existing: Vec<DiskTodoFile> = self.disk_todos.values().cloned().collect();
        if let Some(found) = find_existing_todo(&roots, &self.config, &existing) {
            self.execute_jump(&JumpAction::OpenFile {
                path: found.to_string_lossy().into_owned(),
                line: 1,
                column: 1,
            });
            return;
        }

        match create_default_todo(&target_path, &self.config) {
            Ok(created) => {
                // Open immediately inside the fresh interaction window granted by winc/showPick.
                self.execute_jump(&JumpAction::OpenFile {
                    path: target_str,
                    line: 1,
                    column: 1,
                });
                if created && let Some(loaded) = load_todo_file(&target_path, &roots, &self.config)
                {
                    let key = loaded.path.clone();
                    if self.overview_open {
                        let updated = update_project_bundles_file(
                            &mut self.projects_bundles,
                            &key,
                            Some((&loaded.text, &loaded.parsed)),
                        );
                        if updated {
                            self.render_overview();
                        }
                    }
                    self.disk_todos.insert(key, loaded);
                    self.refresh_status_and_badge();
                    if self.sidebar_open {
                        self.render_sidebar();
                    }
                }
            }
            Err(err) => {
                self.host.notify(
                    "winc/notify",
                    json!({
                        "level": "warning",
                        "message": if self.is_zh() {
                            format!("无法创建 TODO 文件：{err}")
                        } else {
                            err
                        }
                    }),
                );
            }
        }
    }

    pub fn on_tick(&mut self) {
        if let Some(marker) = self.jump_marker
            && Instant::now() >= marker.until
        {
            self.jump_marker = None;
            self.push_doc_decorations(marker.document);
        }
        if let Some((_, pending)) = self.pending_jump
            && Instant::now() >= pending.until
        {
            self.pending_jump = None;
            self.jump_warning(pending.line, false);
        }
        if Instant::now() < self.next_timer_refresh {
            return;
        }
        self.next_timer_refresh = Instant::now() + Duration::from_secs(30);
        let has_timer = |doc: &ParsedDoc| {
            doc.tasks()
                .any(|t| t.is_doing() && t.started_raw().is_some())
        };
        let mut active = false;
        for doc in self.open_docs.values().filter(|d| has_timer(&d.parsed)) {
            self.push_doc_decorations(doc.id);
            active = true;
        }
        if active || self.disk_todos.values().any(|f| has_timer(&f.parsed)) {
            self.refresh_status_and_badge();
            if self.sidebar_open && self.sidebar_tab == 0 {
                self.render_sidebar();
            }
        }
        if self.overview_open
            && self.overview_tab == 1
            && self.projects_bundles.iter().any(|b| b.doing_count > 0)
        {
            self.render_overview();
        }
    }

    fn on_initialize(&mut self, params: &Value) {
        if let Some(locale) = params.get("locale").and_then(Value::as_str) {
            self.locale = locale.to_owned();
        }
        if let Some(settings) = params.get("settings") {
            self.config.update_from_settings(settings);
            self.sync_toggles_from_config();
        }
        self.workspace_root = params.get("workspace").and_then(extract_local_path);
        self.extra_folders = params
            .get("folders")
            .and_then(Value::as_array)
            .map(|list| list.iter().filter_map(extract_local_path).collect())
            .unwrap_or_default();

        self.start_file_watch();
        self.rescan_workspace();
        self.reparse_open_docs();
    }

    fn sync_toggles_from_config(&mut self) {
        self.show_finished_in_files = self.config.files_show_finished;
        self.overview_hide_empty = self.config.projects_hide_empty;
        self.overview_hide_done = self.config.projects_hide_done;
        self.overview_open_new_window = self.config.projects_open_new_window;
    }

    fn on_settings_changed(&mut self, params: &Value) {
        let old_tags = self.config.embedded_tags.clone();
        let old_embedded = self.config.embedded_enabled;
        let old_default_file = self.config.default_file_name.clone();
        if let Some(settings) = params.get("settings") {
            self.config.update_from_settings(settings);
            self.sync_toggles_from_config();
        }
        if old_default_file != self.config.default_file_name {
            self.pending_create_pick = None;
        }
        for file in self.disk_todos.values_mut() {
            file.parsed = ParsedDoc::parse(&file.text, &self.config);
        }
        if old_tags != self.config.embedded_tags || old_embedded != self.config.embedded_enabled {
            self.rescan_embedded();
        }
        self.reparse_open_docs();
        if self.overview_open {
            self.reparse_projects_bundles_in_memory();
            self.render_overview();
        }
    }

    fn on_workspace_changed(&mut self, params: &Value) {
        self.workspace_root = extract_local_path(params);
        self.pending_create_pick = None;
        self.start_file_watch();
        self.rescan_workspace();
        if self.overview_open {
            self.sync_workspace_into_overview();
        }
        self.refresh_status_and_badge();
        if self.sidebar_open {
            self.render_sidebar();
        }
        if self.overview_open {
            self.render_overview();
        }
    }

    fn on_folders_changed(&mut self, params: &Value) {
        self.extra_folders = params
            .get("folders")
            .and_then(Value::as_array)
            .map(|list| list.iter().filter_map(extract_local_path).collect())
            .unwrap_or_default();
        self.pending_create_pick = None;
        self.rescan_workspace();
        if self.overview_open {
            self.sync_workspace_into_overview();
        }
        self.refresh_status_and_badge();
        if self.sidebar_open {
            self.render_sidebar();
        }
        if self.overview_open {
            self.render_overview();
        }
    }

    fn on_projects_changed(&mut self, params: &Value) {
        self.projects_list = parse_projects_list(params);
        self.projects_loaded = true;
        if self.overview_open {
            let live_overrides = live_doc_overrides(&self.open_docs);
            let existing = std::mem::take(&mut self.projects_bundles);
            self.projects_bundles =
                sync_projects_bundles(existing, &self.projects_list, &self.config, &live_overrides);
            self.render_overview();
        }
    }

    fn fetch_and_scan_projects(&mut self) {
        if let Ok(resp) =
            self.host
                .request("winc/getProjects", json!({ "watch": true }), RPC_TIMEOUT)
        {
            self.projects_list = parse_projects_list(&resp);
            self.projects_loaded = true;
        }
        self.rescan_projects_bundles();
    }

    fn rescan_projects_bundles(&mut self) {
        let live_overrides = live_doc_overrides(&self.open_docs);
        self.projects_bundles =
            scan_projects_todos(&self.projects_list, &self.config, &live_overrides);
    }

    fn reparse_projects_bundles_in_memory(&mut self) {
        let live_overrides = live_doc_overrides(&self.open_docs);
        reparse_project_bundles(&mut self.projects_bundles, &self.config, &live_overrides);
    }

    fn update_overview_for_open_doc(&mut self, doc_id: u64) {
        if !self.overview_open {
            return;
        }
        let Some(doc) = self.open_docs.get(&doc_id) else {
            return;
        };
        if doc.remote.is_some() {
            return;
        }
        let Some(path) = doc.path.as_deref() else {
            return;
        };
        if update_project_bundles_file(
            &mut self.projects_bundles,
            path,
            Some((&doc.text, &doc.parsed)),
        ) {
            self.render_overview();
        }
    }

    fn update_overview_for_disk_path(&mut self, path_str: &str) {
        if !self.overview_open {
            return;
        }
        let normalized = normalize_path_str(path_str);
        // Prefer any live local open buffer for this path if one still exists.
        if let Some(doc) = self
            .open_docs
            .values()
            .find(|d| d.remote.is_none() && d.path.as_deref() == Some(normalized.as_str()))
        {
            if update_project_bundles_file(
                &mut self.projects_bundles,
                &normalized,
                Some((&doc.text, &doc.parsed)),
            ) {
                self.render_overview();
            }
            return;
        }

        let updated_disk = if let Some(cached) = self.disk_todos.get(&normalized) {
            Some(cached.clone())
        } else {
            let p = PathBuf::from(&normalized);
            if p.is_file() {
                load_todo_file(&p, &self.workspace_roots(), &self.config)
            } else {
                None
            }
        };

        let updated_ref = updated_disk.as_ref().map(|f| (f.text.as_str(), &f.parsed));
        if update_project_bundles_file(&mut self.projects_bundles, &normalized, updated_ref) {
            self.render_overview();
        }
    }

    fn sync_workspace_into_overview(&mut self) {
        let roots: Vec<PathBuf> = self
            .workspace_roots()
            .into_iter()
            .map(|r| normalize_path(&r))
            .collect();
        if roots.is_empty() || self.projects_bundles.is_empty() {
            return;
        }
        let mut live_overrides: HashMap<String, (String, ParsedDoc)> = HashMap::new();
        for doc in self.open_docs.values() {
            if doc.remote.is_none()
                && let Some(p) = &doc.path
            {
                live_overrides.insert(p.clone(), (doc.text.clone(), doc.parsed.clone()));
            }
        }
        let disk_capped = self.disk_todos.len() >= MAX_TODO_FILES;
        let mut changed = false;

        for bundle in &mut self.projects_bundles {
            let project_root = normalize_path(Path::new(&bundle.project.path));
            let covered_subtrees: Vec<&PathBuf> = roots
                .iter()
                .filter(|r| project_root.starts_with(r.as_path()) || r.starts_with(&project_root))
                .collect();
            if covered_subtrees.is_empty() {
                continue;
            }

            let mut by_path: BTreeMap<String, DiskTodoFile> = bundle
                .files
                .drain(..)
                .filter(|f| {
                    let fp = normalize_path(Path::new(&f.path));
                    let in_covered = covered_subtrees.iter().any(|r| fp.starts_with(r.as_path()));
                    // When workspace scan hit MAX_TODO_FILES, avoid dropping existing files blindly;
                    // only drop files that no longer exist on disk.
                    if !in_covered {
                        true
                    } else if disk_capped {
                        fp.is_file()
                    } else {
                        false
                    }
                })
                .map(|f| (f.path.clone(), f))
                .collect();

            for f in self.disk_todos.values() {
                let fp = normalize_path(Path::new(&f.path));
                if !fp.starts_with(&project_root) {
                    continue;
                }
                let key = fp.to_string_lossy().into_owned();
                let (text, parsed) = live_overrides
                    .get(&key)
                    .cloned()
                    .unwrap_or_else(|| (f.text.clone(), f.parsed.clone()));
                by_path.insert(
                    key.clone(),
                    DiskTodoFile {
                        path: key,
                        display: relative_display(&fp, std::slice::from_ref(&project_root)),
                        text,
                        parsed,
                    },
                );
            }

            // Preserve open local buffers belonging to this project even if absent from disk.
            for (raw_path, (text, parsed)) in &live_overrides {
                let fp = normalize_path(Path::new(raw_path));
                let key = fp.to_string_lossy().into_owned();
                if by_path.contains_key(&key) || !belongs_to_project_todo(&project_root, &fp) {
                    continue;
                }
                by_path.insert(
                    key.clone(),
                    DiskTodoFile {
                        path: key,
                        display: relative_display(&fp, std::slice::from_ref(&project_root)),
                        text: text.clone(),
                        parsed: parsed.clone(),
                    },
                );
            }

            let mut files: Vec<DiskTodoFile> = by_path.into_values().collect();
            files.sort_by(|a, b| a.display.cmp(&b.display));
            bundle.files = files;
            bundle.recompute_counts();
            changed = true;
        }
        if changed {
            sort_project_bundles(&mut self.projects_bundles);
        }
    }

    fn on_files_changed(&mut self, params: &Value) {
        let rescan = params
            .get("rescan")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut overview_changed = false;
        if rescan {
            self.rescan_workspace();
            if self.overview_open {
                self.sync_workspace_into_overview();
                overview_changed = true;
            }
        } else if let Some(files) = params.get("files").and_then(Value::as_array) {
            let roots = self.workspace_roots();
            for item in files {
                let Some(path) = extract_local_path(item) else {
                    continue;
                };
                let key = path.to_string_lossy().into_owned();
                if is_todo_file(&path) {
                    let in_ws = self.is_in_current_workspace(&key);
                    let loaded_opt = if path.is_file() {
                        load_todo_file(&path, &roots, &self.config)
                    } else {
                        None
                    };
                    if in_ws {
                        if let Some(loaded) = &loaded_opt {
                            self.disk_todos.insert(key.clone(), loaded.clone());
                        } else {
                            self.disk_todos.remove(&key);
                        }
                    }
                    if self.overview_open {
                        let open_live = self
                            .open_docs
                            .values()
                            .find(|d| d.remote.is_none() && d.path.as_deref() == Some(key.as_str()))
                            .map(|d| (d.text.as_str(), &d.parsed));
                        let updated = open_live
                            .or_else(|| loaded_opt.as_ref().map(|f| (f.text.as_str(), &f.parsed)));
                        if update_project_bundles_file(&mut self.projects_bundles, &key, updated) {
                            overview_changed = true;
                        }
                    }
                } else if self.config.embedded_enabled {
                    self.rescan_single_embedded(&path);
                }
            }
        }
        self.refresh_status_and_badge();
        if self.sidebar_open {
            self.render_sidebar();
        }
        if self.overview_open && overview_changed {
            self.render_overview();
        }
    }

    fn on_document_saved(&mut self, params: &Value) {
        let Some(path) = extract_local_path(params) else {
            return;
        };
        let key = path.to_string_lossy().into_owned();
        let roots = self.workspace_roots();
        if is_todo_file(&path) {
            if self.is_in_current_workspace(&key)
                && let Some(loaded) = load_todo_file(&path, &roots, &self.config)
            {
                self.disk_todos.insert(loaded.path.clone(), loaded);
            }
            if self.overview_open {
                self.update_overview_for_disk_path(&key);
            }
        } else if self.config.embedded_enabled {
            self.rescan_single_embedded(&path);
            if self.sidebar_open && self.sidebar_tab == 3 {
                self.render_sidebar();
            }
        }
    }

    fn start_file_watch(&self) {
        if self.workspace_root.is_none() && self.extra_folders.is_empty() {
            return;
        }
        self.host
            .request_async("winc/watchFiles", json!({ "patterns": WATCH_PATTERNS }));
    }

    fn rescan_workspace(&mut self) {
        let roots = self.workspace_roots();
        self.disk_todos.clear();
        for file in scan_todo_files(&roots, &self.config) {
            self.disk_todos.insert(file.path.clone(), file);
        }
        self.rescan_embedded();
    }

    pub fn handle_embedded_scan_complete(&mut self, generation: u64, result: EmbeddedScanResult) {
        if self.embedded_worker_gen == Some(generation) {
            self.embedded_worker_gen = None;
            self.embedded_scan_cancel = None;
        }
        if generation != self.embedded_scan_gen {
            if self.embedded_worker_gen.is_none() && self.embedded_rescan_queued {
                self.embedded_rescan_queued = false;
                if self.config.embedded_enabled {
                    self.spawn_embedded_scan();
                }
            }
            return;
        }

        let dirty_paths = std::mem::take(&mut self.embedded_dirty_paths);

        if self.config.embedded_enabled {
            self.embedded_files = result.files;
            self.embedded_truncated_by_files = result.truncated_by_files;
            self.embedded_truncated_by_matches = result.truncated_by_matches;

            // Two-phase replay for files modified while the background scan was running:
            // 1) Remove all dirty paths first so shrinking/deleted files release match quota.
            // 2) Re-scan dirty paths in deterministic order under the unified match cap.
            if !dirty_paths.is_empty() {
                let was_truncated =
                    self.embedded_truncated_by_files || self.embedded_truncated_by_matches;
                let dirty_keys: HashSet<String> = dirty_paths
                    .iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect();
                self.embedded_files
                    .retain(|f| !dirty_keys.contains(&f.path));
                for path in &dirty_paths {
                    self.apply_single_embedded_bounded(path);
                }
                if was_truncated {
                    if self.sidebar_open && self.sidebar_tab == 3 {
                        self.embedded_rescan_queued = true;
                    } else {
                        self.embedded_dirty = true;
                    }
                }
            }
        }
        if self.sidebar_open {
            self.render_sidebar();
        }
        if self.embedded_worker_gen.is_none() && self.embedded_rescan_queued {
            self.embedded_rescan_queued = false;
            if self.config.embedded_enabled {
                if self.sidebar_open && self.sidebar_tab == 3 {
                    self.spawn_embedded_scan();
                } else {
                    self.embedded_dirty = true;
                }
            }
        }
    }

    fn spawn_embedded_scan(&mut self) {
        let Some(tx) = self.event_tx.clone() else {
            return;
        };
        if self.embedded_worker_gen.is_some() {
            self.embedded_rescan_queued = true;
            return;
        }
        self.embedded_scan_gen = self.embedded_scan_gen.wrapping_add(1);
        let generation = self.embedded_scan_gen;
        let cancel = Arc::new(AtomicBool::new(false));
        self.embedded_worker_gen = Some(generation);
        self.embedded_scan_cancel = Some(Arc::clone(&cancel));
        self.embedded_rescan_queued = false;
        self.embedded_dirty = false;
        self.embedded_dirty_paths.clear();
        self.embedded_full_scan_count += 1;

        let roots = self.workspace_roots();
        let tags = self.config.embedded_tags.clone();
        thread::spawn(move || {
            let result = scan_workspace_embedded_cancellable(&roots, &tags, Some(&cancel));
            let _ = tx.send(Incoming::EmbeddedScanComplete { generation, result });
        });
    }

    fn maybe_flush_dirty_embedded(&mut self) {
        if !self.embedded_dirty
            || !self.config.embedded_enabled
            || !(self.sidebar_open && self.sidebar_tab == 3)
        {
            return;
        }
        if self.event_tx.is_some() {
            self.spawn_embedded_scan();
        } else {
            self.rescan_embedded();
        }
    }

    fn rescan_embedded(&mut self) {
        // Bump generation and cooperatively cancel any active worker so old results are discarded
        // and at most one background scan thread runs at a time.
        self.embedded_scan_gen = self.embedded_scan_gen.wrapping_add(1);
        if let Some(cancel) = &self.embedded_scan_cancel {
            cancel.store(true, Ordering::Relaxed);
        }
        self.embedded_dirty = false;
        self.embedded_dirty_paths.clear();

        if !self.config.embedded_enabled {
            self.embedded_rescan_queued = false;
            self.embedded_files.clear();
            self.embedded_truncated_by_files = false;
            self.embedded_truncated_by_matches = false;
            return;
        }
        if self.event_tx.is_some() {
            self.embedded_files.clear();
            self.embedded_truncated_by_files = false;
            self.embedded_truncated_by_matches = false;
            if self.embedded_worker_gen.is_some() {
                self.embedded_rescan_queued = true;
            } else {
                self.spawn_embedded_scan();
            }
            return;
        }
        let roots = self.workspace_roots();
        let scan = scan_workspace_embedded(&roots, &self.config.embedded_tags);
        self.embedded_full_scan_count += 1;
        self.embedded_files = scan.files;
        self.embedded_truncated_by_files = scan.truncated_by_files;
        self.embedded_truncated_by_matches = scan.truncated_by_matches;
    }

    fn apply_single_embedded_bounded(&mut self, normalized: &Path) {
        let path_str = normalized.to_string_lossy().into_owned();
        if !self.is_in_current_workspace(&path_str) {
            return;
        }

        let was_present = self.embedded_files.iter().any(|f| f.path == path_str);
        let scannable = normalized.is_file() && should_scan_code_file(normalized);
        if !was_present && !scannable {
            return;
        }

        self.embedded_files.retain(|f| f.path != path_str);

        if scannable && let Some(text) = read_bounded_code_file(normalized) {
            let roots = self.workspace_roots();
            let display = relative_display(normalized, &roots);
            if let Some(mut file) =
                scan_text_for_embedded(&path_str, &display, &text, &self.config.embedded_tags)
            {
                let existing_total: usize = self.embedded_files.iter().map(|f| f.items.len()).sum();
                let room = MAX_TOTAL_MATCHES.saturating_sub(existing_total);
                if file.items.len() > room {
                    file.items.truncate(room);
                    self.embedded_truncated_by_matches = true;
                }
                if !file.items.is_empty() {
                    self.embedded_files.push(file);
                    self.embedded_files
                        .sort_by(|a, b| a.display.cmp(&b.display));
                }
            }
        }
    }

    fn rescan_single_embedded(&mut self, path: &Path) {
        let normalized = normalize_path(path);
        let path_str = normalized.to_string_lossy().into_owned();
        if !self.is_in_current_workspace(&path_str) {
            return;
        }

        let was_present = self.embedded_files.iter().any(|f| f.path == path_str);
        let scannable = normalized.is_file() && should_scan_code_file(&normalized);
        let scan_in_flight = self.embedded_worker_gen.is_some();
        if !was_present && !scannable && !scan_in_flight {
            return;
        }

        let was_truncated = self.embedded_truncated_by_files || self.embedded_truncated_by_matches;
        self.apply_single_embedded_bounded(&normalized);

        if scan_in_flight {
            // Remember this path so when the in-flight scan finishes it cannot overwrite this save.
            self.embedded_dirty_paths.insert(normalized);
            return;
        }

        // If the scan was already truncated, never synchronously walk 2,000 files on the message
        // loop: defer while the Code tab is closed, or coalesce a single background scan when visible.
        if was_truncated {
            if self.sidebar_open && self.sidebar_tab == 3 && self.event_tx.is_some() {
                self.spawn_embedded_scan();
            } else {
                self.embedded_dirty = true;
            }
        }
    }

    fn on_document_opened(&mut self, params: &Value) {
        let Some(id) = params.get("document").and_then(Value::as_u64) else {
            return;
        };
        let revision = params.get("revision").and_then(Value::as_u64).unwrap_or(0);
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("TODO")
            .to_owned();
        let remote = params.get("remote").filter(|v| !v.is_null()).cloned();
        let path = params.get("path").and_then(Value::as_str).map(|p| {
            if remote.is_none() {
                normalize_path_str(p)
            } else {
                p.to_owned()
            }
        });
        let text = params
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();

        let parsed = ParsedDoc::parse(&text, &self.config);
        self.open_docs.insert(
            id,
            TrackedDoc {
                id,
                revision,
                name,
                path,
                remote,
                text,
                parsed,
            },
        );
        if self.active_doc.is_none() {
            self.active_doc = Some(id);
        }

        self.push_doc_visuals(id);
        self.refresh_status_and_badge();
        if self.sidebar_open {
            self.render_sidebar();
        }
        self.update_overview_for_open_doc(id);
    }

    fn on_document_changed(&mut self, params: &Value) {
        let Some(id) = params.get("document").and_then(Value::as_u64) else {
            return;
        };
        let Some(doc) = self.open_docs.get_mut(&id) else {
            return;
        };
        self.pending_jump = self.pending_jump.filter(|(_, m)| m.document != id);
        self.jump_marker = self.jump_marker.filter(|m| m.document != id);
        if let Some(rev) = params.get("revision").and_then(Value::as_u64) {
            doc.revision = rev;
        }

        if let Some(full) = params.get("text").and_then(Value::as_str) {
            doc.text = full.to_owned();
        } else if let Some(changes) = params.get("changes").and_then(Value::as_array) {
            for change in changes {
                apply_incremental_change(&mut doc.text, change);
            }
        }
        doc.parsed = ParsedDoc::parse(&doc.text, &self.config);

        self.push_doc_visuals(id);
        self.refresh_status_and_badge();
        if self.sidebar_open {
            self.render_sidebar();
        }
        self.update_overview_for_open_doc(id);
    }

    fn on_document_closed(&mut self, params: &Value) {
        let Some(id) = params.get("document").and_then(Value::as_u64) else {
            return;
        };
        let closed = self.open_docs.remove(&id);
        self.pending_jump = self.pending_jump.filter(|(_, m)| m.document != id);
        self.jump_marker = self.jump_marker.filter(|m| m.document != id);
        let closed_local_path = closed
            .as_ref()
            .filter(|d| d.remote.is_none())
            .and_then(|d| d.path.clone());
        if let Some(path_str) = &closed_local_path
            && self.is_in_current_workspace(path_str)
        {
            let p = PathBuf::from(path_str);
            let roots = self.workspace_roots();
            if p.is_file() {
                if let Some(loaded) = load_todo_file(&p, &roots, &self.config) {
                    self.disk_todos.insert(path_str.clone(), loaded);
                }
            } else {
                self.disk_todos.remove(path_str);
            }
        }
        if self.active_doc == Some(id) {
            self.active_doc = None;
        }
        self.refresh_status_and_badge();
        if self.sidebar_open {
            self.render_sidebar();
        }
        if let Some(path_str) = closed_local_path {
            self.update_overview_for_disk_path(&path_str);
        }
    }

    fn on_active_editor_changed(&mut self, params: &Value) {
        let is_remote = params.get("remote").is_some_and(|r| !r.is_null());
        self.active_file_path = if is_remote {
            None
        } else {
            params
                .get("path")
                .and_then(Value::as_str)
                .map(normalize_path_str)
        };

        let doc_id = params.get("document").and_then(Value::as_u64);
        let needs_refresh =
            self.active_doc != doc_id || doc_id.is_some_and(|id| self.open_docs.contains_key(&id));
        self.active_doc = doc_id;
        if self.sidebar_open
            && (needs_refresh || (self.sidebar_tab == 3 && self.embedded_active_only))
        {
            self.refresh_status_and_badge();
            self.render_sidebar();
        } else if needs_refresh {
            self.refresh_status_and_badge();
        }
    }

    fn on_action(&mut self, params: &Value) {
        let Some(action_name) = params.get("action").and_then(Value::as_str) else {
            return;
        };
        if action_name == "open-todo" {
            self.open_or_create_default_todo();
            return;
        }
        let Some(action) = TodoAction::from_name(action_name) else {
            return;
        };
        self.run_editor_action(action, None);
    }

    fn open_or_create_default_todo(&mut self) {
        let roots = self.workspace_roots();
        let existing: Vec<DiskTodoFile> = self.disk_todos.values().cloned().collect();
        if let Some(path) = find_existing_todo(&roots, &self.config, &existing) {
            self.execute_jump(&JumpAction::OpenFile {
                path: path.to_string_lossy().into_owned(),
                line: 1,
                column: 1,
            });
            return;
        }

        if self.pending_create_pick.is_some() {
            return;
        }

        match default_todo_target(&roots, &self.config) {
            Ok(target_path) => {
                let display = relative_display(&target_path, &roots);
                let zh = self.is_zh();
                let req_id = self.host.request_async(
                    "winc/showPick",
                    json!({
                        "title": if zh { "未找到 TODO 文件" } else { "No TODO file found" },
                        "placeholder": if zh {
                            "确认是否新建 TODO 文件，或按 Esc 取消"
                        } else {
                            "Confirm creating a new TODO file, or press Esc to cancel"
                        },
                        "selected": 0,
                        "items": [
                            {
                                "label": if zh {
                                    format!("新建 {display}")
                                } else {
                                    format!("Create {display}")
                                },
                                "detail": if zh {
                                    format!("工作区根目录 · {display}")
                                } else {
                                    format!("Workspace root · {display}")
                                }
                            },
                            {
                                "label": if zh { "取消" } else { "Cancel" },
                                "detail": if zh {
                                    "不创建任何文件"
                                } else {
                                    "Do not create any file"
                                }
                            }
                        ]
                    }),
                );
                if let Some(id) = req_id {
                    self.pending_create_pick = Some((id, target_path));
                }
            }
            Err(err) => {
                self.host.notify(
                    "winc/notify",
                    json!({
                        "level": "warning",
                        "message": if self.is_zh() {
                            format!("无法打开 TODO 文件：{err}")
                        } else {
                            err
                        }
                    }),
                );
            }
        }
    }

    fn on_decoration_clicked(&mut self, params: &Value) {
        let Some(line) = params.get("line").and_then(Value::as_u64) else {
            return;
        };
        let item = params
            .get("item")
            .and_then(Value::as_str)
            .unwrap_or("toggle-done");
        let Some(action) = TodoAction::from_name(item) else {
            return;
        };
        self.run_editor_action(action, Some(line as usize));
    }

    fn run_editor_action(&mut self, action: TodoAction, forced_line: Option<usize>) {
        let editor = match self
            .host
            .request("winc/getEditor", json!({ "text": true }), RPC_TIMEOUT)
        {
            Ok(val) if !val.is_null() => val,
            _ => return,
        };

        let Some(document) = editor.get("document").and_then(Value::as_u64) else {
            return;
        };
        let Some(revision) = editor.get("revision").and_then(Value::as_u64) else {
            return;
        };
        let Some(text) = editor.get("text").and_then(Value::as_str) else {
            return;
        };

        let line_ranges: Vec<(usize, usize)> = if let Some(line) = forced_line {
            vec![(line, line)]
        } else {
            extract_selection_line_ranges(&editor)
        };
        if line_ranges.is_empty()
            && !matches!(action, TodoAction::Archive | TodoAction::SortPriority)
        {
            return;
        }

        let (edits, skipped_with_open_subtasks) = if action == TodoAction::Archive {
            let outcome = archive_finished_with_report(text, &self.config);
            (outcome.edits, outcome.skipped_with_open_subtasks)
        } else {
            (
                apply_action(text, &line_ranges, action, &self.config, now_local()),
                0,
            )
        };

        if edits.is_empty() {
            if action == TodoAction::Archive {
                let message = if skipped_with_open_subtasks > 0 {
                    if self.is_zh() {
                        format!(
                            "保留了 {skipped_with_open_subtasks} 项包含未完成子任务的已完成或已取消任务，请先完成或移出子任务后再归档"
                        )
                    } else {
                        format!(
                            "Kept {skipped_with_open_subtasks} finished/cancelled task(s) with unfinished subtasks; finish or move them before archiving"
                        )
                    }
                } else if self.is_zh() {
                    "没有可归档的已完成或已取消任务".to_owned()
                } else {
                    "No finished tasks to archive".to_owned()
                };
                self.host
                    .notify("winc/notify", json!({ "message": message }));
            } else if action == TodoAction::SortPriority {
                self.host.notify(
                    "winc/notify",
                    json!({
                        "message": if self.is_zh() {
                            "任务列表已按优先级排好序"
                        } else {
                            "Tasks are already sorted by priority"
                        }
                    }),
                );
            }
            return;
        }

        let edit_values: Vec<Value> = edits.iter().map(|e| e.to_json()).collect();
        let applied = self.host.request(
            "winc/applyEdit",
            json!({
                "document": document,
                "revision": revision,
                "edits": edit_values
            }),
            RPC_TIMEOUT,
        );
        if applied.is_ok() && action == TodoAction::Archive && skipped_with_open_subtasks > 0 {
            self.host.notify(
                "winc/notify",
                json!({
                    "message": if self.is_zh() {
                        format!(
                            "已归档完成项（保留了 {skipped_with_open_subtasks} 项含未完成子任务的已完成或已取消任务）"
                        )
                    } else {
                        format!(
                            "Archived finished tasks (kept {skipped_with_open_subtasks} with unfinished subtasks)"
                        )
                    }
                }),
            );
        }
    }

    fn on_status_clicked(&mut self, params: &Value) {
        if params.get("id").and_then(Value::as_str) != Some(STATUS_ID) {
            return;
        }
        if let Some(target) = self.status_target.clone() {
            self.execute_jump(&target);
        }
    }

    fn on_completion(&self, params: &Value) -> Value {
        let Some((line_1based, start_col, end_col, has_existing_args)) =
            self.find_at_tag_completion_range(params)
        else {
            return json!({ "items": [] });
        };

        let now_ts = format_timestamp(now_local());
        let zh = self.is_zh();
        let range = json!({
            "start": { "line": line_1based, "column": start_col },
            "end": { "line": line_1based, "column": end_col }
        });

        // When the cursor is inside a tag that already has `(...)` arguments (e.g. `@es|t(2h)`),
        // offer only parameterized tag names without duplicating parentheses.
        let candidates: Vec<(&str, &str, &str, String, bool)> = if has_existing_args {
            vec![
                (
                    "@started",
                    "@started",
                    if zh {
                        "开始时间标签（保留已有参数）"
                    } else {
                        "Start timestamp tag (keeps existing arguments)"
                    },
                    "@started".to_owned(),
                    false,
                ),
                (
                    "@est",
                    "@est",
                    if zh {
                        "预估工时标签（保留已有参数）"
                    } else {
                        "Estimate tag (keeps existing arguments)"
                    },
                    "@est".to_owned(),
                    false,
                ),
            ]
        } else {
            vec![
                (
                    "@critical",
                    "@critical",
                    if zh {
                        "最高优先级（显示在 Critical 视图）"
                    } else {
                        "Critical priority (Critical view)"
                    },
                    "@critical".to_owned(),
                    false,
                ),
                (
                    "@high",
                    "@high",
                    if zh { "高优先级" } else { "High priority" },
                    "@high".to_owned(),
                    false,
                ),
                (
                    "@low",
                    "@low",
                    if zh { "低优先级" } else { "Low priority" },
                    "@low".to_owned(),
                    false,
                ),
                (
                    "@today",
                    "@today",
                    if zh {
                        "今日目标"
                    } else {
                        "Scheduled for today"
                    },
                    "@today".to_owned(),
                    false,
                ),
                (
                    "@doing",
                    "@doing",
                    if zh {
                        "标记为进行中（显示在 Doing 视图）"
                    } else {
                        "Mark as active (Doing view)"
                    },
                    "@doing".to_owned(),
                    false,
                ),
                (
                    "@started(...)",
                    "@started",
                    if zh {
                        "带当前时间的开始标记"
                    } else {
                        "Start timestamp tag"
                    },
                    format!("@started({now_ts})"),
                    false,
                ),
                (
                    "@est(30m)",
                    "@est(30m)",
                    if zh {
                        "预估工时 30 分钟"
                    } else {
                        "Estimate 30 minutes"
                    },
                    "@est(${1:30m})".to_owned(),
                    true,
                ),
                (
                    "@est(1h)",
                    "@est(1h)",
                    if zh {
                        "预估工时 1 小时"
                    } else {
                        "Estimate 1 hour"
                    },
                    "@est(${1:1h})".to_owned(),
                    true,
                ),
            ]
        };

        let items: Vec<Value> = candidates
            .into_iter()
            .enumerate()
            .map(
                |(idx, (label, filter_text, detail, insert_text, snippet))| {
                    json!({
                        "label": label,
                        "kind": 14,
                        "detail": detail,
                        "filterText": filter_text,
                        "sortText": format!("{idx:02}"),
                        "insertText": insert_text,
                        "snippet": snippet,
                        "range": range
                    })
                },
            )
            .collect();

        json!({ "items": items })
    }

    /// Returns `(line_1based, start_col_1based, end_col_1based, has_existing_args)` covering `@<tag>`
    /// when the cursor is positioned on a standalone `@` built-in tag prefix; returns `None` for
    /// normal words, emails, custom hyphenated/dotted tags (e.g. `@client-hi`), or mismatched/missing revisions.
    fn find_at_tag_completion_range(&self, params: &Value) -> Option<(usize, usize, usize, bool)> {
        let doc_id = params.get("document").and_then(Value::as_u64)?;
        let rev = params.get("revision").and_then(Value::as_u64)?;
        let doc = self.open_docs.get(&doc_id)?;
        if rev != doc.revision {
            return None;
        }
        let line_1based = params.pointer("/position/line").and_then(Value::as_u64)? as usize;
        let col_1based = params.pointer("/position/column").and_then(Value::as_u64)? as usize;
        if line_1based == 0 || col_1based == 0 {
            return None;
        }
        let parsed_line = doc.parsed.lines.get(line_1based - 1)?;
        let chars: Vec<char> = parsed_line.raw.chars().collect();
        let cursor_idx = col_1based - 1;
        if cursor_idx > chars.len() {
            return None;
        }

        let mut prefix_start = cursor_idx;
        while prefix_start > 0 && is_tag_name_char(chars[prefix_start - 1]) {
            prefix_start -= 1;
        }
        if prefix_start == 0 || chars[prefix_start - 1] != '@' {
            return None;
        }
        let at_idx = prefix_start - 1;
        if at_idx > 0 && !chars[at_idx - 1].is_whitespace() {
            return None;
        }

        // All built-in tags are pure ASCII letters; skip custom tags containing `-`, `.`, `_`, or digits
        // (e.g. `@client-hi`) so Winc's word-boundary filtering can never replace them with `@high`.
        if chars[prefix_start..cursor_idx]
            .iter()
            .any(|c| !c.is_ascii_alphabetic())
        {
            return None;
        }

        let mut tag_end = cursor_idx;
        while tag_end < chars.len() && is_tag_name_char(chars[tag_end]) {
            tag_end += 1;
        }
        if chars[prefix_start..tag_end]
            .iter()
            .any(|c| !c.is_ascii_alphabetic())
        {
            return None;
        }
        let has_existing_args = chars.get(tag_end) == Some(&'(');
        Some((line_1based, at_idx + 1, tag_end + 1, has_existing_args))
    }

    fn on_page_opened(&mut self, params: &Value) {
        match params.get("page").and_then(Value::as_str) {
            Some(SIDEBAR_PAGE_ID) => {
                self.sidebar_open = true;
                self.maybe_flush_dirty_embedded();
                self.render_sidebar();
            }
            Some(OVERVIEW_PAGE_ID) => {
                self.overview_open = true;
                self.fetch_and_scan_projects();
                self.render_overview();
            }
            _ => {}
        }
    }

    fn on_page_closed(&mut self, params: &Value) {
        match params.get("page").and_then(Value::as_str) {
            Some(SIDEBAR_PAGE_ID) => {
                self.sidebar_open = false;
            }
            Some(OVERVIEW_PAGE_ID) => {
                self.overview_open = false;
            }
            _ => {}
        }
    }

    fn on_page_change(&mut self, params: &Value) {
        let page = params.get("page").and_then(Value::as_str).unwrap_or("");
        let id = params.get("id").and_then(Value::as_str).unwrap_or("");
        let selected_tab = params
            .get("selected")
            .or_else(|| (params["property"] == "selected").then(|| &params["value"]))
            .and_then(Value::as_u64);

        if page == SIDEBAR_PAGE_ID {
            match id {
                "todo-tabs" => {
                    if let Some(selected) = selected_tab {
                        self.sidebar_tab = selected as usize;
                        self.maybe_flush_dirty_embedded();
                        self.render_sidebar();
                    }
                }
                "todo-show-finished" => {
                    if let Some(val) = params.get("value").and_then(Value::as_bool) {
                        self.show_finished_in_files = val;
                        self.render_sidebar();
                    }
                }
                "todo-embedded-active" => {
                    if let Some(val) = params.get("value").and_then(Value::as_bool) {
                        self.embedded_active_only = val;
                        self.render_sidebar();
                    }
                }
                _ if id.starts_with("todo-tree-") => {
                    if let Some(selected_id) = params.get("selected").and_then(Value::as_str)
                        && let Some(target) = self.sidebar_targets.get(selected_id).cloned()
                    {
                        self.execute_jump(&target);
                    }
                }
                _ => {}
            }
        } else if page == OVERVIEW_PAGE_ID {
            match id {
                "ov-tabs" => {
                    if let Some(selected) = selected_tab {
                        self.overview_tab = selected as usize;
                        self.render_overview();
                    }
                }
                "ov-hide-empty" => {
                    if let Some(val) = params.get("value").and_then(Value::as_bool) {
                        self.overview_hide_empty = val;
                        self.render_overview();
                    }
                }
                "ov-hide-done" => {
                    if let Some(val) = params.get("value").and_then(Value::as_bool) {
                        self.overview_hide_done = val;
                        self.render_overview();
                    }
                }
                "ov-new-window" => {
                    if let Some(val) = params.get("value").and_then(Value::as_bool) {
                        self.overview_open_new_window = val;
                    }
                }
                _ if id.starts_with("ov-tree-") => {
                    if let Some(selected_id) = params.get("selected").and_then(Value::as_str)
                        && let Some(target) = self.overview_targets.get(selected_id).cloned()
                    {
                        self.execute_jump(&target);
                    }
                }
                _ => {}
            }
        }
    }

    fn on_page_input(&mut self, params: &Value) {
        let page = params.get("page").and_then(Value::as_str).unwrap_or("");
        let id = params.get("id").and_then(Value::as_str).unwrap_or("");
        let value = params
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();

        if page == SIDEBAR_PAGE_ID && id == "todo-filter" {
            self.filter_query = value;
            self.render_sidebar();
        } else if page == OVERVIEW_PAGE_ID && id == "ov-filter" {
            self.overview_filter = value;
            self.render_overview();
        }
    }

    fn on_page_click(&mut self, params: &Value) {
        let page = params.get("page").and_then(Value::as_str).unwrap_or("");
        let id = params.get("id").and_then(Value::as_str).unwrap_or("");

        // Winc emits a click even for an already-selected row. Selection/expansion
        // changes alone must not open the file a second time.
        if let Some(item) = params.get("item").and_then(Value::as_str) {
            let target = match page {
                SIDEBAR_PAGE_ID if id.starts_with("todo-tree-") => self.sidebar_targets.get(item),
                OVERVIEW_PAGE_ID if id.starts_with("ov-tree-") => self.overview_targets.get(item),
                _ => None,
            };
            if let Some(target) = target.cloned() {
                self.execute_jump(&target);
            }
            return;
        }

        if page == SIDEBAR_PAGE_ID {
            match id {
                "todo-clear-filter" => {
                    self.filter_query.clear();
                    self.render_sidebar();
                }
                "todo-open-default" => {
                    self.open_or_create_default_todo();
                }
                "todo-refresh" => {
                    self.rescan_workspace();
                    self.refresh_status_and_badge();
                    self.render_sidebar();
                }
                _ => {}
            }
        } else if page == OVERVIEW_PAGE_ID {
            match id {
                "ov-refresh" => {
                    self.fetch_and_scan_projects();
                    self.render_overview();
                }
                "ov-clear-filter" => {
                    self.overview_filter.clear();
                    self.render_overview();
                }
                _ => {}
            }
        }
    }

    fn reparse_open_docs(&mut self) {
        let ids: Vec<u64> = self.open_docs.keys().copied().collect();
        for id in ids {
            if let Some(doc) = self.open_docs.get_mut(&id) {
                doc.parsed = ParsedDoc::parse(&doc.text, &self.config);
            }
            self.push_doc_visuals(id);
        }
        self.refresh_status_and_badge();
        if self.sidebar_open {
            self.render_sidebar();
        }
        if self.overview_open {
            self.render_overview();
        }
    }

    fn push_doc_visuals(&self, doc_id: u64) {
        self.push_doc_decorations(doc_id);
        self.push_doc_colors(doc_id);
    }

    fn push_doc_decorations(&self, doc_id: u64) {
        let Some(doc) = self.open_docs.get(&doc_id) else {
            return;
        };
        let payload = build_decorations(
            doc.id,
            doc.revision,
            &doc.parsed,
            &self.config,
            now_local(),
            self.is_zh(),
            self.jump_marker
                .filter(|m| m.document == doc_id && m.revision == doc.revision)
                .map(|m| m.line),
        );
        self.host.notify("winc/setDecorations", payload);
    }

    fn push_doc_colors(&self, doc_id: u64) {
        let Some(doc) = self.open_docs.get(&doc_id) else {
            return;
        };
        let payload = build_colors(doc.id, doc.revision, &doc.parsed);
        self.host.notify("winc/setColors", payload);
    }

    fn unified_todo_sources(&self) -> Vec<TodoSource> {
        let roots = self.workspace_roots();
        let mut open_paths = HashSet::new();
        let mut sources = Vec::new();

        for doc in self.open_docs.values() {
            if doc.remote.is_none()
                && let Some(p) = &doc.path
            {
                open_paths.insert(p.clone());
            }
            let display = doc
                .path
                .as_deref()
                .map(|p| relative_display(Path::new(p), &roots))
                .unwrap_or_else(|| doc.name.clone());
            sources.push(TodoSource {
                key: format!("doc-{}", doc.id),
                display,
                path: doc.path.clone(),
                document: Some(doc.id),
                is_active: self.active_doc == Some(doc.id),
                parsed: doc.parsed.clone(),
            });
        }

        for (idx, file) in self.disk_todos.values().enumerate() {
            if open_paths.contains(&file.path) {
                continue;
            }
            sources.push(TodoSource {
                key: format!("disk-{idx}"),
                display: file.display.clone(),
                path: Some(file.path.clone()),
                document: None,
                is_active: false,
                parsed: file.parsed.clone(),
            });
        }

        sources.sort_by(|a, b| {
            b.is_active
                .cmp(&a.is_active)
                .then_with(|| a.display.cmp(&b.display))
                .then_with(|| a.key.cmp(&b.key))
        });
        sources
    }

    fn refresh_status_and_badge(&mut self) {
        let now = now_local();
        let zh = self.is_zh();
        let sources = self.unified_todo_sources();

        let mut doing_all: Vec<(&TodoSource, &TaskItem)> = Vec::new();
        for src in &sources {
            for task in src.parsed.doing_tasks() {
                doing_all.push((src, task));
            }
        }

        let doing_count = doing_all.len();
        // Only refresh every second while the displayed unit is seconds.
        if doing_all.iter().any(|(_, task)| {
            task.started_raw()
                .and_then(parse_timestamp)
                .is_some_and(|start| (0..60).contains(&(now - start).num_seconds()))
        }) {
            self.next_timer_refresh = Instant::now();
        }
        self.host.notify(
            "winc/setBadge",
            json!({
                "page": SIDEBAR_PAGE_ID,
                "badge": if doing_count > 0 { json!(doing_count) } else { Value::Null },
                "tooltip": if zh {
                    format!("{doing_count} 项任务进行中")
                } else {
                    format!("{doing_count} active task(s)")
                }
            }),
        );

        if let Some((src, first)) = doing_all.first() {
            let timing = first.elapsed(now);
            let elapsed = timing
                .display()
                .map(|d| format!(" · {d}"))
                .unwrap_or_default();
            let progress = if first.has_subtasks() {
                format!(
                    " ({}/{})",
                    first.subtask_stats.finished(),
                    first.subtask_stats.total()
                )
            } else {
                String::new()
            };
            let title_short = truncate_chars(&first.title, 28);
            let extra = if doing_count > 1 {
                format!(" (+{})", doing_count - 1)
            } else {
                String::new()
            };
            let status_text = format!("▶ {title_short}{progress}{elapsed}{extra}");
            let ctx = first.full_context_path();
            let loc = if ctx.is_empty() {
                src.display.clone()
            } else {
                format!("{} · {}", ctx.join(" / "), src.display)
            };
            let mut sub_info = if first.has_subtasks() {
                let stats = first.subtask_stats;
                if zh {
                    format!(
                        "\n子任务进度：{}/{} ({}%)",
                        stats.finished(),
                        stats.total(),
                        stats.percentage()
                    )
                } else {
                    format!(
                        "\nSubtasks: {}/{} ({}%)",
                        stats.finished(),
                        stats.total(),
                        stats.percentage()
                    )
                }
            } else {
                String::new()
            };
            if let Some(hint) = timing.subtask_hint(zh) {
                sub_info.push('\n');
                sub_info.push_str(&hint);
            }
            let tooltip = if zh {
                format!(
                    "进行中：{} ({loc}){sub_info}\n点击跳转到任务行",
                    first.title
                )
            } else {
                format!(
                    "Doing: {} ({loc}){sub_info}\nClick to jump to task",
                    first.title
                )
            };
            self.status_target = src.jump(first.line + 1);
            self.host.notify(
                "winc/setStatus",
                json!({
                    "id": STATUS_ID,
                    "text": status_text,
                    "tooltip": tooltip,
                    "align": "left"
                }),
            );
        } else {
            self.status_target = None;
            self.host.notify(
                "winc/setStatus",
                json!({
                    "id": STATUS_ID,
                    "text": Value::Null
                }),
            );
        }
    }

    fn render_sidebar(&mut self) {
        let zh = self.is_zh();
        let now = now_local();
        let query = self.filter_query.to_ascii_lowercase();
        self.sidebar_targets.clear();

        let sources = self.unified_todo_sources();

        let mut total_open = 0usize;
        let mut total_finished = 0usize;
        let mut doing_items = Vec::new();
        let mut doing_matched_count = 0usize;
        let mut critical_items = Vec::new();
        let mut files_items = Vec::new();

        for src in &sources {
            for t in src.parsed.tasks() {
                if !t.in_archive {
                    match t.state {
                        TaskState::Open => total_open += 1,
                        TaskState::Done | TaskState::Cancelled => total_finished += 1,
                    }
                }
            }

            let make_src_jump = |line: usize| src.jump(line);

            let (src_doing_nodes, src_doing_count) = build_doing_tree_items(
                &src.parsed,
                &format!("doing-{}", src.key),
                &src.display,
                &src.display,
                &query,
                false,
                now,
                &mut self.sidebar_targets,
                &make_src_jump,
            );
            doing_items.extend(src_doing_nodes);
            doing_matched_count += src_doing_count;

            for t in src.parsed.critical_tasks() {
                if !matches_query(t, &query) {
                    continue;
                }
                let item_id = format!("crit-{}-{}", src.key, t.line + 1);
                if let Some(jump) = make_src_jump(t.line + 1) {
                    self.sidebar_targets.insert(item_id.clone(), jump);
                }
                let mut detail_parts = Vec::new();
                if t.has_subtasks() {
                    detail_parts.push(format!(
                        "{}/{}",
                        t.subtask_stats.finished(),
                        t.subtask_stats.total()
                    ));
                }
                let ctx = t.full_context_path();
                let location = format!("{}:{}", src.display, t.line + 1);
                if ctx.is_empty() {
                    detail_parts.push(location);
                } else {
                    detail_parts.push(format!("{} · {location}", ctx.join(" / ")));
                }
                critical_items.push(json!({
                    "id": item_id,
                    "text": t.title,
                    "detail": detail_parts.join(" · "),
                    "icon": "winc:warning",
                    "tooltip": format!("{}:{}", src.display, t.line + 1)
                }));
            }

            if let Some(node) = self.build_file_tree_node(src, &query) {
                files_items.push(node);
            }
        }

        let mut embedded_tree = Vec::new();
        let mut embedded_count = 0usize;
        let mut new_embedded_targets: Vec<(String, JumpAction)> = Vec::new();
        for file in &self.embedded_files {
            if self.embedded_active_only
                && self.active_file_path.as_deref() != Some(file.path.as_str())
            {
                continue;
            }
            let matched: Vec<Value> = file
                .items
                .iter()
                .filter(|item| {
                    query.is_empty()
                        || item.tag.to_ascii_lowercase().contains(&query)
                        || item.text.to_ascii_lowercase().contains(&query)
                        || file.display.to_ascii_lowercase().contains(&query)
                })
                .map(|item| {
                    let item_id = format!("emb-{}-{}", file.display, item.line);
                    new_embedded_targets.push((
                        item_id.clone(),
                        JumpAction::OpenFile {
                            path: item.path.clone(),
                            line: item.line,
                            column: item.column,
                        },
                    ));
                    let icon = match item.tag.as_str() {
                        "FIXME" | "BUG" => "winc:warning",
                        "HACK" => "winc:code",
                        _ => "winc:tag",
                    };
                    json!({
                        "id": item_id,
                        "text": format!("[{}] {}", item.tag, item.text),
                        "detail": format!(":{}", item.line),
                        "icon": icon,
                        "tooltip": format!("{}:{}", item.display, item.line)
                    })
                })
                .collect();

            if !matched.is_empty() {
                embedded_count += matched.len();
                let file_id = format!("emb-file-{}", file.display);
                new_embedded_targets.push((
                    file_id.clone(),
                    JumpAction::OpenFile {
                        path: file.path.clone(),
                        line: file.items.first().map_or(1, |i| i.line),
                        column: 1,
                    },
                ));
                embedded_tree.push(json!({
                    "id": file_id,
                    "text": file.display,
                    "icon": "winc:file-code",
                    "expanded": true,
                    "count": matched.len(),
                    "items": matched
                }));
            }
        }
        self.sidebar_targets.extend(new_embedded_targets);

        let start_shortcut = if cfg!(target_os = "macos") {
            "Ctrl+Option+S"
        } else {
            "Alt+S"
        };
        let doing_tab = if doing_items.is_empty() {
            json!({
                "type": "text",
                "muted": true,
                "text": if zh {
                    format!("暂无进行中的任务。在 .todo 文件中按 {start_shortcut} 开始一项任务。")
                } else {
                    format!("No active tasks. Press {start_shortcut} on a todo line to start one.")
                }
            })
        } else {
            json!({
                "type": "tree",
                "id": "todo-tree-doing",
                "items": doing_items
            })
        };

        let critical_tab = if critical_items.is_empty() {
            json!({
                "type": "text",
                "muted": true,
                "text": if zh {
                    "暂无未开始的 @critical 任务。"
                } else {
                    "No unstarted @critical tasks."
                }
            })
        } else {
            json!({
                "type": "tree",
                "id": "todo-tree-critical",
                "items": critical_items
            })
        };

        let files_content = if files_items.is_empty() {
            json!({
                "type": "text",
                "muted": true,
                "text": if zh {
                    "当前工作区未发现 .todo / TODO 文件。点击上方「打开 TODO」可快速创建。"
                } else {
                    "No .todo / TODO files found in workspace. Click 'Open TODO' above to create one."
                }
            })
        } else {
            json!({
                "type": "tree",
                "id": "todo-tree-files",
                "items": files_items
            })
        };
        let files_tab = json!({
            "type": "box",
            "direction": "column",
            "gap": 6,
            "children": [
                {
                    "type": "checkbox",
                    "id": "todo-show-finished",
                    "label": if zh { "显示已完成与归档项" } else { "Show finished & archived" },
                    "value": self.show_finished_in_files
                },
                files_content
            ]
        });

        let embedded_content = if !self.config.embedded_enabled {
            json!({
                "type": "text",
                "muted": true,
                "text": if zh {
                    "已在插件设置中关闭代码内 TODO 扫描。"
                } else {
                    "Embedded code TODO scanning is disabled in settings."
                }
            })
        } else if embedded_tree.is_empty() {
            json!({
                "type": "text",
                "muted": true,
                "text": if zh {
                    if self.embedded_active_only {
                        "当前文件中未找到 TODO / FIXME 注释。"
                    } else {
                        "工作区源码中未找到 TODO / FIXME 注释。"
                    }
                } else if self.embedded_active_only {
                    "No TODO / FIXME comments in the active file."
                } else {
                    "No TODO / FIXME comments found in workspace."
                }
            })
        } else {
            json!({
                "type": "tree",
                "id": "todo-tree-embedded",
                "items": embedded_tree
            })
        };
        let embedded_truncated =
            self.embedded_truncated_by_files || self.embedded_truncated_by_matches;
        let mut embedded_children = vec![json!({
            "type": "checkbox",
            "id": "todo-embedded-active",
            "label": if zh { "仅看当前文件" } else { "Active file only" },
            "value": self.embedded_active_only
        })];
        if self.config.embedded_enabled && embedded_truncated {
            let notice = match (
                self.embedded_truncated_by_files,
                self.embedded_truncated_by_matches,
            ) {
                (true, true) => {
                    if zh {
                        format!(
                            "结果已截断：达到扫描上限（{MAX_SCANNED_FILES} 个文件 / {MAX_TOTAL_MATCHES} 条匹配），部分源码 TODO 未显示。"
                        )
                    } else {
                        format!(
                            "Results truncated: scan limit reached ({MAX_SCANNED_FILES} files / {MAX_TOTAL_MATCHES} matches); some code TODOs are not shown."
                        )
                    }
                }
                (true, false) => {
                    if zh {
                        format!(
                            "结果已截断：已扫描前 {MAX_SCANNED_FILES} 个文件，其余文件未继续扫描。"
                        )
                    } else {
                        format!(
                            "Results truncated: stopped after scanning {MAX_SCANNED_FILES} files; remaining files were not scanned."
                        )
                    }
                }
                (false, true) => {
                    if zh {
                        format!(
                            "结果已截断：已达到 {MAX_TOTAL_MATCHES} 条匹配上限，其余文件未继续扫描。"
                        )
                    } else {
                        format!(
                            "Results truncated: stopped after {MAX_TOTAL_MATCHES} matches; remaining files were not scanned."
                        )
                    }
                }
                (false, false) => unreachable!(),
            };
            embedded_children.push(json!({
                "type": "text",
                "muted": true,
                "text": notice
            }));
        }
        embedded_children.push(embedded_content);

        let embedded_tab = json!({
            "type": "box",
            "direction": "column",
            "gap": 6,
            "children": embedded_children
        });

        let embedded_count_label =
            if embedded_truncated && !self.embedded_active_only && query.is_empty() {
                format!("{embedded_count}+")
            } else {
                embedded_count.to_string()
            };

        let titles = if zh {
            vec![
                format!("进行中 ({doing_matched_count})"),
                format!("高优 ({})", critical_items.len()),
                format!("文件 ({})", sources.len()),
                format!("代码 ({embedded_count_label})"),
            ]
        } else {
            vec![
                format!("Doing ({doing_matched_count})"),
                format!("Critical ({})", critical_items.len()),
                format!("Files ({})", sources.len()),
                format!("Code ({embedded_count_label})"),
            ]
        };

        let mut nodes = vec![
            json!({
                "type": "box",
                "direction": "row",
                "gap": 6,
                "children": [
                    {
                        "type": "button",
                        "id": "todo-open-default",
                        "text": if zh { "打开 TODO" } else { "Open TODO" },
                        "icon": "winc:open",
                        "compact": true
                    },
                    {
                        "type": "button",
                        "id": "todo-refresh",
                        "text": if zh { "刷新" } else { "Refresh" },
                        "icon": "winc:refresh",
                        "subtle": true,
                        "compact": true
                    }
                ]
            }),
            json!({
                "type": "input",
                "id": "todo-filter",
                "value": self.filter_query,
                "placeholder": if zh { "筛选任务、@标签或代码 TODO..." } else { "Filter tasks, @tags, or code TODOs..." }
            }),
        ];

        if !self.filter_query.is_empty() {
            nodes.push(json!({
                "type": "button",
                "id": "todo-clear-filter",
                "text": if zh { "清除筛选" } else { "Clear filter" },
                "subtle": true,
                "compact": true
            }));
        }

        let total_tasks = total_open + total_finished;
        if total_tasks > 0 {
            let ratio = total_finished as f64 / total_tasks as f64;
            let pct = (ratio * 100.0).round() as u32;
            let progress_text = if zh {
                format!("{total_finished}/{total_tasks} 已完成 ({pct}%) · {total_open} 待办")
            } else {
                format!("{total_finished}/{total_tasks} done ({pct}%) · {total_open} open")
            };
            nodes.push(json!({
                "type": "progress",
                "kind": "bar",
                "value": ratio,
                "text": progress_text
            }));
        }

        nodes.push(json!({
            "type": "tabs",
            "id": "todo-tabs",
            "selected": self.sidebar_tab.min(3),
            "titles": titles,
            "children": [doing_tab, critical_tab, files_tab, embedded_tab]
        }));

        self.host.notify(
            "winc/render",
            json!({
                "page": SIDEBAR_PAGE_ID,
                "nodes": nodes
            }),
        );
    }

    fn render_overview(&mut self) {
        let zh = self.is_zh();
        let now = now_local();
        let query = self.overview_filter.to_ascii_lowercase();
        let mut new_targets = HashMap::new();

        let mut total_projects = 0usize;
        let mut total_open = 0usize;
        let mut total_finished = 0usize;
        let mut all_projects_tree = Vec::new();
        let mut all_doing_items = Vec::new();
        let mut all_doing_count = 0usize;
        let mut all_critical_items = Vec::new();

        for (p_idx, bundle) in self.projects_bundles.iter().enumerate() {
            let project_in_ws = self.is_in_current_workspace(&bundle.project.path);
            let project_matches_query =
                !query.is_empty() && bundle.project.name.to_ascii_lowercase().contains(&query);
            let mut file_nodes = Vec::new();
            let mut project_visible_tasks = 0usize;

            for (f_idx, file) in bundle.files.iter().enumerate() {
                let display_ctx = format!("{} · {}", bundle.project.name, file.display);
                let tooltip_prefix = format!("{} → {}", bundle.project.name, file.display);
                let make_ov_jump = |line: usize| {
                    Some(self.make_overview_jump(
                        project_in_ws,
                        &bundle.project.path,
                        &file.path,
                        line,
                        file.parsed.task_column(line),
                    ))
                };

                let (ov_doing_nodes, ov_doing_cnt) = build_doing_tree_items(
                    &file.parsed,
                    &format!("ov-doing-{p_idx}-{f_idx}"),
                    &display_ctx,
                    &tooltip_prefix,
                    &query,
                    project_matches_query,
                    now,
                    &mut new_targets,
                    &make_ov_jump,
                );
                all_doing_items.extend(ov_doing_nodes);
                all_doing_count += ov_doing_cnt;

                for t in file.parsed.critical_tasks() {
                    if !matches_overview_query(&bundle.project.name, t, &query) {
                        continue;
                    }
                    let item_id = format!("ov-crit-{p_idx}-{f_idx}-{}", t.line + 1);
                    if let Some(jump) = make_ov_jump(t.line + 1) {
                        new_targets.insert(item_id.clone(), jump);
                    }
                    let mut detail_parts = Vec::new();
                    if t.has_subtasks() {
                        detail_parts.push(format!(
                            "{}/{}",
                            t.subtask_stats.finished(),
                            t.subtask_stats.total()
                        ));
                    }
                    let ctx = t.full_context_path();
                    if !ctx.is_empty() {
                        detail_parts.push(ctx.join(" / "));
                    }
                    detail_parts.push(display_ctx.clone());
                    all_critical_items.push(json!({
                        "id": item_id,
                        "text": t.title,
                        "detail": detail_parts.join(" · "),
                        "icon": "winc:warning",
                        "tooltip": format!("{tooltip_prefix}:{}", t.line + 1)
                    }));
                }

                let (doc_nodes, visible_in_file) = build_parsed_doc_tree_nodes(
                    &file.parsed,
                    &format!("ov-{p_idx}-{f_idx}"),
                    !self.overview_hide_done,
                    false,
                    false,
                    &query,
                    project_matches_query,
                    MAX_OVERVIEW_TREE_DEPTH,
                    &mut new_targets,
                    &make_ov_jump,
                );
                project_visible_tasks += visible_in_file;

                if !doc_nodes.is_empty() {
                    let file_id = format!("ov-file-{p_idx}-{f_idx}");
                    new_targets.insert(
                        file_id.clone(),
                        self.make_overview_jump(
                            project_in_ws,
                            &bundle.project.path,
                            &file.path,
                            1,
                            1,
                        ),
                    );
                    let open_in_file = file
                        .parsed
                        .tasks()
                        .filter(|t| !t.in_archive && t.state == TaskState::Open)
                        .count();
                    let file_count = if open_in_file > 0 {
                        open_in_file
                    } else {
                        visible_in_file
                    };
                    file_nodes.push(json!({
                        "id": file_id,
                        "text": file.display,
                        "icon": "winc:file",
                        "expanded": true,
                        "count": file_count,
                        "items": doc_nodes
                    }));
                }
            }

            let is_empty =
                bundle.files.is_empty() || (self.overview_hide_done && bundle.open_count == 0);
            if self.overview_hide_empty && is_empty {
                continue;
            }
            if !query.is_empty()
                && project_visible_tasks == 0
                && !bundle.project.name.to_ascii_lowercase().contains(&query)
            {
                continue;
            }

            total_projects += 1;
            total_open += bundle.open_count;
            total_finished += bundle.finished_count();

            let proj_id = format!("ov-proj-{p_idx}");
            new_targets.insert(
                proj_id.clone(),
                JumpAction::OpenFolder {
                    path: bundle.project.path.clone(),
                    remote: bundle.project.remote.clone(),
                },
            );
            let mut detail_parts = Vec::new();
            if bundle.total_count() > 0 {
                detail_parts.push(format!(
                    "{}/{}",
                    bundle.finished_count(),
                    bundle.total_count()
                ));
            }
            if bundle.doing_count > 0 {
                detail_parts.push(format!("▶ {}", bundle.doing_count));
            }
            if bundle.critical_count > 0 {
                detail_parts.push(format!("! {}", bundle.critical_count));
            }
            if project_in_ws {
                detail_parts.push(if zh {
                    "当前窗口".to_owned()
                } else {
                    "current".to_owned()
                });
            }

            all_projects_tree.push(json!({
                "id": proj_id,
                "text": bundle.project.name,
                "detail": detail_parts.join(" · "),
                "icon": "winc:folder",
                "expanded": project_in_ws || bundle.doing_count > 0 || bundle.critical_count > 0,
                "count": bundle.open_count,
                "tooltip": bundle.project.path,
                "items": file_nodes
            }));
        }
        self.overview_targets = new_targets;

        let all_tab = if !self.projects_loaded {
            json!({
                "type": "text",
                "muted": true,
                "text": if zh {
                    "无法读取项目列表，请在「设置 › 插件 › Todo++」中批准 projects 权限后点击刷新。"
                } else {
                    "Unable to read projects list. Approve the 'projects' permission for Todo++ and click Refresh."
                }
            })
        } else if all_projects_tree.is_empty() {
            json!({
                "type": "text",
                "muted": true,
                "text": if zh {
                    "最近打开的项目中暂无匹配的待办项。可取消勾选「隐藏空项目」或点击刷新。"
                } else {
                    "No matching todos found across recent projects. Uncheck 'Hide empty' or click Refresh."
                }
            })
        } else {
            json!({
                "type": "tree",
                "id": "ov-tree-all",
                "items": all_projects_tree
            })
        };

        let doing_tab = if all_doing_items.is_empty() {
            json!({
                "type": "text",
                "muted": true,
                "text": if zh { "跨项目暂无进行中的任务。" } else { "No active tasks across projects." }
            })
        } else {
            json!({
                "type": "tree",
                "id": "ov-tree-doing",
                "items": all_doing_items
            })
        };

        let critical_tab = if all_critical_items.is_empty() {
            json!({
                "type": "text",
                "muted": true,
                "text": if zh { "跨项目暂无未开始的 @critical 任务。" } else { "No unstarted @critical tasks across projects." }
            })
        } else {
            json!({
                "type": "tree",
                "id": "ov-tree-critical",
                "items": all_critical_items
            })
        };

        let titles = if zh {
            vec![
                format!("全部项目 ({total_projects})"),
                format!("全部进行中 ({all_doing_count})"),
                format!("全部高优 ({})", all_critical_items.len()),
            ]
        } else {
            vec![
                format!("Projects ({total_projects})"),
                format!("All Doing ({all_doing_count})"),
                format!("All Critical ({})", all_critical_items.len()),
            ]
        };

        let mut nodes = vec![
            json!({
                "type": "heading",
                "text": if zh { "Todo++ 跨项目待办总览" } else { "Todo++ Projects Overview" }
            }),
            json!({
                "type": "text",
                "muted": true,
                "text": if zh {
                    "聚合你在 Winc 中最近打开的所有本地项目待办；点击当前工作区任务直达对应行，点击其他项目将在 Winc 中打开该项目。"
                } else {
                    "Aggregates .todo files across your recent local Winc projects. Click current-workspace tasks to jump to line, or other projects to open them."
                }
            }),
            json!({
                "type": "box",
                "direction": "row",
                "gap": 8,
                "children": [
                    {
                        "type": "button",
                        "id": "ov-refresh",
                        "text": if zh { "刷新全部项目" } else { "Refresh All" },
                        "icon": "winc:refresh",
                        "primary": true,
                        "compact": true
                    },
                    {
                        "type": "checkbox",
                        "id": "ov-hide-empty",
                        "label": if zh { "隐藏空项目" } else { "Hide empty" },
                        "value": self.overview_hide_empty
                    },
                    {
                        "type": "checkbox",
                        "id": "ov-hide-done",
                        "label": if zh { "隐藏已完成" } else { "Hide finished" },
                        "value": self.overview_hide_done
                    },
                    {
                        "type": "checkbox",
                        "id": "ov-new-window",
                        "label": if zh { "新窗口打开其他项目" } else { "Open others in new window" },
                        "value": self.overview_open_new_window
                    }
                ]
            }),
            json!({
                "type": "input",
                "id": "ov-filter",
                "value": self.overview_filter,
                "placeholder": if zh { "按项目名、任务或 @标签筛选..." } else { "Filter by project, task, or @tag..." }
            }),
        ];

        if !self.overview_filter.is_empty() {
            nodes.push(json!({
                "type": "button",
                "id": "ov-clear-filter",
                "text": if zh { "清除筛选" } else { "Clear filter" },
                "subtle": true,
                "compact": true
            }));
        }

        let total_tasks = total_open + total_finished;
        if total_tasks > 0 {
            let ratio = total_finished as f64 / total_tasks as f64;
            let pct = (ratio * 100.0).round() as u32;
            let progress_text = if zh {
                format!(
                    "{total_projects} 个项目 · {total_finished}/{total_tasks} 已完成 ({pct}%) · {all_doing_count} 进行中 · {} 高优",
                    all_critical_items.len()
                )
            } else {
                format!(
                    "{total_projects} projects · {total_finished}/{total_tasks} done ({pct}%) · {all_doing_count} doing · {} critical",
                    all_critical_items.len()
                )
            };
            nodes.push(json!({
                "type": "progress",
                "kind": "bar",
                "value": ratio,
                "text": progress_text
            }));
        }

        nodes.push(json!({
            "type": "tabs",
            "id": "ov-tabs",
            "selected": self.overview_tab.min(2),
            "titles": titles,
            "children": [all_tab, doing_tab, critical_tab]
        }));

        self.host.notify(
            "winc/render",
            json!({
                "page": OVERVIEW_PAGE_ID,
                "nodes": nodes
            }),
        );
    }

    fn make_overview_jump(
        &self,
        in_current_workspace: bool,
        project_path: &str,
        file_path: &str,
        line: usize,
        column: usize,
    ) -> JumpAction {
        if in_current_workspace {
            JumpAction::OpenFile {
                path: file_path.to_owned(),
                line,
                column,
            }
        } else {
            JumpAction::OpenFolder {
                path: project_path.to_owned(),
                remote: None,
            }
        }
    }

    fn build_file_tree_node(&mut self, src: &TodoSource, query: &str) -> Option<Value> {
        let make_jump = |line: usize| src.jump(line);

        let (root_children, _) = build_parsed_doc_tree_nodes(
            &src.parsed,
            &src.key,
            self.show_finished_in_files,
            true,
            true,
            query,
            false,
            MAX_SIDEBAR_TREE_DEPTH,
            &mut self.sidebar_targets,
            &make_jump,
        );

        if root_children.is_empty() && !query.is_empty() {
            return None;
        }

        let open_count = src
            .parsed
            .tasks()
            .filter(|t| !t.in_archive && t.state == TaskState::Open)
            .count();
        let file_id = format!("file-{}", src.key);
        if let Some(path) = &src.path {
            self.sidebar_targets.insert(
                file_id.clone(),
                JumpAction::OpenFile {
                    path: path.clone(),
                    line: 1,
                    column: 1,
                },
            );
        }
        Some(json!({
            "id": file_id,
            "text": src.display,
            "icon": "winc:file",
            "expanded": true,
            "count": open_count,
            "items": root_children
        }))
    }

    fn jump_warning(&self, line: usize, denied: bool) {
        let message = match (self.is_zh(), denied) {
            (true, true) => {
                format!("无法确认第 {line} 行的光标位置，请检查 Todo++ 的命令和工作区权限。")
            }
            (false, true) => format!(
                "Could not confirm the cursor on line {line}. Check Todo++ command and workspace permissions."
            ),
            (true, false) => format!("无法确认第 {line} 行的光标位置，请在目标文件中重试。"),
            (false, false) => format!(
                "Could not confirm the cursor on line {line}. Retry with the target file active."
            ),
        };
        self.host
            .notify("winc/notify", json!({ "message": message }));
    }

    fn execute_jump(&mut self, target: &JumpAction) {
        // Only the most recent click may show a marker or report a failure.
        self.pending_jump = None;
        if let Some(previous) = self.jump_marker.take() {
            self.push_doc_decorations(previous.document);
        }
        match target {
            &JumpAction::Document {
                document,
                line,
                column,
            } => {
                let Some(doc) = self.open_docs.get(&document) else {
                    return self.jump_warning(line, false);
                };
                // openFile activates the tab and gives the editor focus. Remote
                // references are objects and must not be paired with a local path.
                let mut open = json!({"view": "text", "line": line, "column": column});
                if let Some(remote) = &doc.remote {
                    open["remote"] = remote.clone();
                } else if let Some(path) = &doc.path {
                    open["path"] = json!(path);
                } else if self.active_doc != Some(document) {
                    return self.jump_warning(line, false);
                }
                if doc.path.is_some() || doc.remote.is_some() {
                    self.host.notify("winc/openFile", open);
                }

                // Position the caret against the live buffer, including unsaved
                // edits. A collapsed selection cannot overwrite the task on typing.
                let pos = json!({"line": line, "column": column});
                let request = self.host.request_async(
                    "winc/setSelection",
                    json!({
                        "document": document, "revision": doc.revision,
                        "selections": [{"start": pos, "end": pos}]
                    }),
                );
                self.pending_jump = request.map(|id| {
                    (
                        id,
                        JumpMarker {
                            document,
                            revision: doc.revision,
                            line,
                            until: Instant::now() + RPC_TIMEOUT,
                        },
                    )
                });
            }
            JumpAction::OpenFile { path, line, column } => {
                self.host.notify(
                    "winc/openFile",
                    json!({
                        "path": path, "line": line, "column": column, "view": "text"
                    }),
                );
            }
            JumpAction::OpenFolder { path, remote } => {
                let mut params = serde_json::Map::new();
                params.insert("path".into(), json!(path));
                if let Some(r) = remote {
                    params.insert("remote".into(), json!(r));
                }
                params.insert("newWindow".into(), json!(self.overview_open_new_window));
                self.host
                    .request_async("winc/openFolder", Value::Object(params));
            }
        }
    }
}

fn task_icon(t: &TaskItem) -> &'static str {
    match t.state {
        TaskState::Done => "winc:check",
        TaskState::Cancelled => "winc:stop",
        TaskState::Open if t.is_doing() => "winc:run",
        TaskState::Open if t.is_critical_unstarted() => "winc:warning",
        TaskState::Open => "winc:task",
    }
}

fn task_self_matches_query(task: &TaskItem, query_lower: &str) -> bool {
    if query_lower.is_empty() {
        return true;
    }
    if task.title.to_ascii_lowercase().contains(query_lower) {
        return true;
    }
    task.tags.iter().any(|t| {
        let full = format!("@{}", t.name.to_ascii_lowercase());
        full.contains(query_lower)
    })
}

enum DocNodeKind {
    ArchiveHeader,
    Project {
        in_archive: bool,
        open_count: usize,
    },
    Task {
        state: TaskState,
        in_archive: bool,
        is_doing: bool,
        open_subtasks: usize,
        self_matches: bool,
    },
}

struct DocTreeNode {
    id: String,
    line_1based: usize,
    text: String,
    detail: String,
    icon: &'static str,
    kind: DocNodeKind,
    children: Vec<DocTreeNode>,
}

struct TreeRenderCtx<'a> {
    show_finished: bool,
    include_archive: bool,
    keep_empty_projects: bool,
    query: &'a str,
    base_matches_query: bool,
    max_depth: usize,
    targets: &'a mut HashMap<String, JumpAction>,
    make_jump: &'a dyn Fn(usize) -> Option<JumpAction>,
}

#[allow(clippy::too_many_arguments)]
fn build_parsed_doc_tree_nodes(
    parsed: &ParsedDoc,
    id_prefix: &str,
    show_finished: bool,
    include_archive: bool,
    keep_empty_projects: bool,
    query: &str,
    base_matches_query: bool,
    max_depth: usize,
    targets: &mut HashMap<String, JumpAction>,
    make_jump: &dyn Fn(usize) -> Option<JumpAction>,
) -> (Vec<Value>, usize) {
    let mut roots: Vec<DocTreeNode> = Vec::new();
    // Stack of (indent_width, is_archive_root, node)
    let mut stack: Vec<(usize, bool, DocTreeNode)> = Vec::new();

    let pop_one = |stack: &mut Vec<(usize, bool, DocTreeNode)>, roots: &mut Vec<DocTreeNode>| {
        if let Some((_, _, node)) = stack.pop() {
            if let Some((_, _, parent)) = stack.last_mut() {
                parent.children.push(node);
            } else {
                roots.push(node);
            }
        }
    };

    for line in &parsed.lines {
        match &line.kind {
            LineKind::Empty | LineKind::Comment => {}
            LineKind::ArchiveHeader => {
                while !stack.is_empty() {
                    pop_one(&mut stack, &mut roots);
                }
                stack.push((
                    0,
                    true,
                    DocTreeNode {
                        id: format!("arch-{id_prefix}-{}", line.index + 1),
                        line_1based: line.index + 1,
                        text: "Archive".to_owned(),
                        detail: String::new(),
                        icon: "winc:archive",
                        kind: DocNodeKind::ArchiveHeader,
                        children: Vec::new(),
                    },
                ));
            }
            LineKind::Project {
                name,
                indent_width,
                in_archive,
            } => {
                while stack
                    .last()
                    .is_some_and(|(w, is_arch, _)| !*is_arch && *w >= *indent_width)
                {
                    pop_one(&mut stack, &mut roots);
                }
                let stats = parsed.project_stats_at(line.index);
                let detail = stats
                    .filter(|s| s.total() > 0)
                    .map(|s| format!("{}/{}", s.finished(), s.total()))
                    .unwrap_or_default();
                let open_count = stats.map_or(0, |s| s.open);
                stack.push((
                    *indent_width,
                    false,
                    DocTreeNode {
                        id: format!("proj-{id_prefix}-{}", line.index + 1),
                        line_1based: line.index + 1,
                        text: name.clone(),
                        detail,
                        icon: "winc:list",
                        kind: DocNodeKind::Project {
                            in_archive: *in_archive,
                            open_count,
                        },
                        children: Vec::new(),
                    },
                ));
            }
            LineKind::Task(t) => {
                while stack
                    .last()
                    .is_some_and(|(w, is_arch, _)| !*is_arch && *w >= t.indent_width)
                {
                    pop_one(&mut stack, &mut roots);
                }
                let detail = if !t.in_archive && t.has_subtasks() {
                    format!(
                        "{}/{} · :{}",
                        t.subtask_stats.finished(),
                        t.subtask_stats.total(),
                        t.line + 1
                    )
                } else {
                    format!(":{}", t.line + 1)
                };
                stack.push((
                    t.indent_width,
                    false,
                    DocTreeNode {
                        id: format!("ftask-{id_prefix}-{}", t.line + 1),
                        line_1based: t.line + 1,
                        text: t.title.clone(),
                        detail,
                        icon: task_icon(t),
                        kind: DocNodeKind::Task {
                            state: t.state,
                            in_archive: t.in_archive,
                            is_doing: t.is_doing(),
                            open_subtasks: t.subtask_stats.open,
                            self_matches: task_self_matches_query(t, query),
                        },
                        children: Vec::new(),
                    },
                ));
            }
            LineKind::Text { indent_width, .. } => {
                while stack
                    .last()
                    .is_some_and(|(w, is_arch, _)| !*is_arch && *w >= *indent_width)
                {
                    pop_one(&mut stack, &mut roots);
                }
            }
        }
    }
    while !stack.is_empty() {
        pop_one(&mut stack, &mut roots);
    }

    let mut ctx = TreeRenderCtx {
        show_finished,
        include_archive,
        keep_empty_projects,
        query,
        base_matches_query,
        max_depth,
        targets,
        make_jump,
    };
    render_doc_tree_slice(roots, false, 0, &mut ctx)
}

fn render_doc_tree_slice(
    nodes: Vec<DocTreeNode>,
    ancestor_matched: bool,
    depth: usize,
    ctx: &mut TreeRenderCtx<'_>,
) -> (Vec<Value>, usize) {
    let mut out = Vec::new();
    let mut total_tasks = 0usize;

    for node in nodes {
        match node.kind {
            DocNodeKind::ArchiveHeader => {
                if !ctx.include_archive || !ctx.show_finished {
                    continue;
                }
                let (children, child_tasks) =
                    render_doc_tree_slice(node.children, ancestor_matched, depth + 1, ctx);
                if children.is_empty() && !ctx.query.is_empty() {
                    continue;
                }
                if let Some(jump) = (ctx.make_jump)(node.line_1based) {
                    ctx.targets.insert(node.id.clone(), jump);
                }
                total_tasks += child_tasks;
                let mut obj = serde_json::Map::new();
                obj.insert("id".into(), json!(node.id));
                obj.insert("text".into(), json!(node.text));
                obj.insert("icon".into(), json!(node.icon));
                obj.insert("expanded".into(), json!(true));
                if !children.is_empty() {
                    obj.insert("count".into(), json!(children.len()));
                    if depth >= ctx.max_depth {
                        out.push(Value::Object(obj));
                        out.extend(children);
                    } else {
                        obj.insert("items".into(), json!(children));
                        out.push(Value::Object(obj));
                    }
                } else {
                    out.push(Value::Object(obj));
                }
            }
            DocNodeKind::Project {
                in_archive,
                open_count,
            } => {
                if in_archive && (!ctx.include_archive || !ctx.show_finished) {
                    continue;
                }
                let self_matches =
                    !ctx.query.is_empty() && node.text.to_ascii_lowercase().contains(ctx.query);
                let (children, child_tasks) = render_doc_tree_slice(
                    node.children,
                    ancestor_matched || self_matches,
                    depth + 1,
                    ctx,
                );
                let keep = !children.is_empty()
                    || (ctx.keep_empty_projects && ctx.query.is_empty() && !in_archive);
                if !keep {
                    continue;
                }
                if let Some(jump) = (ctx.make_jump)(node.line_1based) {
                    ctx.targets.insert(node.id.clone(), jump);
                }
                total_tasks += child_tasks;
                let mut obj = serde_json::Map::new();
                obj.insert("id".into(), json!(node.id));
                obj.insert("text".into(), json!(node.text));
                if !node.detail.is_empty() {
                    obj.insert("detail".into(), json!(node.detail));
                }
                obj.insert("icon".into(), json!(node.icon));
                obj.insert("expanded".into(), json!(true));
                if !children.is_empty() {
                    let count = if open_count > 0 {
                        open_count
                    } else {
                        children.len()
                    };
                    obj.insert("count".into(), json!(count));
                    if depth >= ctx.max_depth {
                        out.push(Value::Object(obj));
                        out.extend(children);
                    } else {
                        obj.insert("items".into(), json!(children));
                        out.push(Value::Object(obj));
                    }
                } else {
                    out.push(Value::Object(obj));
                }
            }
            DocNodeKind::Task {
                state,
                in_archive,
                is_doing,
                open_subtasks,
                self_matches,
            } => {
                if in_archive && (!ctx.include_archive || !ctx.show_finished) {
                    continue;
                }
                let (children, child_tasks) = render_doc_tree_slice(
                    node.children,
                    ancestor_matched || self_matches,
                    depth + 1,
                    ctx,
                );
                let state_visible =
                    ctx.show_finished || state == TaskState::Open || !children.is_empty();
                let query_visible = ctx.query.is_empty()
                    || ctx.base_matches_query
                    || ancestor_matched
                    || self_matches
                    || !children.is_empty();
                if !(state_visible && query_visible) {
                    continue;
                }
                if let Some(jump) = (ctx.make_jump)(node.line_1based) {
                    ctx.targets.insert(node.id.clone(), jump);
                }
                total_tasks += 1 + child_tasks;
                let mut obj = serde_json::Map::new();
                obj.insert("id".into(), json!(node.id));
                obj.insert("text".into(), json!(node.text));
                obj.insert("detail".into(), json!(node.detail));
                obj.insert("icon".into(), json!(node.icon));
                if !children.is_empty() {
                    if open_subtasks > 0 {
                        obj.insert("count".into(), json!(open_subtasks));
                    }
                    if depth >= ctx.max_depth {
                        out.push(Value::Object(obj));
                        out.extend(children);
                    } else {
                        let expanded = open_subtasks > 0 || is_doing || !ctx.query.is_empty();
                        obj.insert("expanded".into(), json!(expanded));
                        obj.insert("items".into(), json!(children));
                        out.push(Value::Object(obj));
                    }
                } else {
                    out.push(Value::Object(obj));
                }
            }
        }
    }

    (out, total_tasks)
}

#[allow(clippy::too_many_arguments)]
fn build_doing_tree_items(
    parsed: &ParsedDoc,
    id_prefix: &str,
    display_context: &str,
    tooltip_prefix: &str,
    query: &str,
    base_matches_query: bool,
    now: chrono::NaiveDateTime,
    targets: &mut HashMap<String, JumpAction>,
    make_jump: &dyn Fn(usize) -> Option<JumpAction>,
) -> (Vec<Value>, usize) {
    let mut items = Vec::new();
    let mut matched_doing = 0usize;

    for t in parsed.tasks().filter(|t| t.in_doing_tree()) {
        // Keep the path to a running subtask even after its parent loses @started.
        if parsed.has_doing_ancestor(t.line) {
            continue;
        }
        let root_self_matches = base_matches_query || matches_query(t, query);
        let (sub_nodes, nested_doing) = build_doing_subtasks(
            parsed,
            t,
            t.is_doing(),
            id_prefix,
            tooltip_prefix,
            query,
            root_self_matches,
            1,
            now,
            targets,
            make_jump,
        );
        if !query.is_empty() && !root_self_matches && sub_nodes.is_empty() {
            continue;
        }

        let item_id = format!("{id_prefix}-{}", t.line + 1);
        if let Some(jump) = make_jump(t.line + 1) {
            targets.insert(item_id.clone(), jump);
        }
        matched_doing += (usize::from(t.is_doing() && root_self_matches) + nested_doing).max(1);

        let mut detail_parts = Vec::new();
        if let Some(elapsed) = t.elapsed(now).display() {
            detail_parts.push(elapsed);
        }
        if t.has_subtasks() {
            detail_parts.push(format!(
                "{}/{}",
                t.subtask_stats.finished(),
                t.subtask_stats.total()
            ));
        }
        let ctx = t.full_context_path();
        let location = format!("{display_context}:{}", t.line + 1);
        if ctx.is_empty() {
            detail_parts.push(location);
        } else {
            detail_parts.push(format!("{} · {location}", ctx.join(" / ")));
        }

        let mut obj = serde_json::Map::new();
        obj.insert("id".into(), json!(item_id));
        obj.insert("text".into(), json!(t.title));
        obj.insert("detail".into(), json!(detail_parts.join(" · ")));
        obj.insert("icon".into(), json!(task_icon(t)));
        obj.insert(
            "tooltip".into(),
            json!(format!("{tooltip_prefix}:{}", t.line + 1)),
        );
        if !sub_nodes.is_empty() {
            obj.insert("expanded".into(), json!(true));
            if t.subtask_stats.open > 0 {
                obj.insert("count".into(), json!(t.subtask_stats.open));
            }
            obj.insert("items".into(), json!(sub_nodes));
        }
        items.push(Value::Object(obj));
    }

    (items, matched_doing)
}

#[allow(clippy::too_many_arguments)]
fn build_doing_subtasks(
    parsed: &ParsedDoc,
    parent: &TaskItem,
    show_all_open: bool,
    id_prefix: &str,
    tooltip_prefix: &str,
    query: &str,
    ancestor_matched: bool,
    depth: usize,
    now: chrono::NaiveDateTime,
    targets: &mut HashMap<String, JumpAction>,
    make_jump: &dyn Fn(usize) -> Option<JumpAction>,
) -> (Vec<Value>, usize) {
    let mut out = Vec::new();
    let mut doing_count = 0usize;

    if !parent.has_subtasks() {
        return (out, doing_count);
    }
    for child in parsed.direct_subtasks(parent.line) {
        // An implicit parent only supplies context for its active branches.
        if !show_all_open && !child.is_doing() && !child.has_doing_descendant {
            continue;
        }
        let child_self_matches = task_self_matches_query(child, query);
        let (grand_children, nested_doing) = build_doing_subtasks(
            parsed,
            child,
            show_all_open || child.is_doing(),
            id_prefix,
            tooltip_prefix,
            query,
            ancestor_matched || child_self_matches,
            depth + 1,
            now,
            targets,
            make_jump,
        );

        let actionable = child.state == TaskState::Open || !grand_children.is_empty();
        if !actionable {
            continue;
        }
        let query_ok = query.is_empty()
            || ancestor_matched
            || child_self_matches
            || !grand_children.is_empty();
        if !query_ok {
            continue;
        }

        let item_id = format!("{id_prefix}-{}", child.line + 1);
        if let Some(jump) = make_jump(child.line + 1) {
            targets.insert(item_id.clone(), jump);
        }
        doing_count += usize::from(child.is_doing()) + nested_doing;

        let mut detail_parts = Vec::new();
        if child.in_doing_tree()
            && let Some(elapsed) = child.elapsed(now).display()
        {
            detail_parts.push(elapsed);
        }
        if child.has_subtasks() {
            detail_parts.push(format!(
                "{}/{}",
                child.subtask_stats.finished(),
                child.subtask_stats.total()
            ));
        }
        detail_parts.push(format!(":{}", child.line + 1));

        let mut obj = serde_json::Map::new();
        obj.insert("id".into(), json!(item_id));
        obj.insert("text".into(), json!(child.title));
        obj.insert("detail".into(), json!(detail_parts.join(" · ")));
        obj.insert("icon".into(), json!(task_icon(child)));
        obj.insert(
            "tooltip".into(),
            json!(format!("{tooltip_prefix}:{}", child.line + 1)),
        );
        if !grand_children.is_empty() {
            if child.subtask_stats.open > 0 {
                obj.insert("count".into(), json!(child.subtask_stats.open));
            }
            if depth >= MAX_DOING_TREE_DEPTH {
                out.push(Value::Object(obj));
                out.extend(grand_children);
            } else {
                obj.insert("expanded".into(), json!(true));
                obj.insert("items".into(), json!(grand_children));
                out.push(Value::Object(obj));
            }
        } else {
            out.push(Value::Object(obj));
        }
    }

    (out, doing_count)
}

fn live_doc_overrides(open_docs: &HashMap<u64, TrackedDoc>) -> HashMap<String, (&str, &ParsedDoc)> {
    let mut overrides = HashMap::new();
    for doc in open_docs.values() {
        if doc.remote.is_none()
            && let Some(p) = &doc.path
        {
            overrides.insert(p.clone(), (doc.text.as_str(), &doc.parsed));
        }
    }
    overrides
}

fn is_tag_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')
}

fn extract_local_path(val: &Value) -> Option<PathBuf> {
    if val.get("remote").is_some_and(|r| !r.is_null()) {
        return None;
    }
    let path = val.get("path").and_then(Value::as_str)?;
    if path.is_empty() {
        None
    } else {
        Some(normalize_path(Path::new(path)))
    }
}

fn matches_query(task: &TaskItem, query_lower: &str) -> bool {
    if query_lower.is_empty() {
        return true;
    }
    if task_self_matches_query(task, query_lower) {
        return true;
    }
    task.project_path
        .iter()
        .chain(task.parent_tasks.iter())
        .any(|p| p.to_ascii_lowercase().contains(query_lower))
}

fn matches_overview_query(project_name: &str, task: &TaskItem, query_lower: &str) -> bool {
    if query_lower.is_empty() {
        return true;
    }
    project_name.to_ascii_lowercase().contains(query_lower) || matches_query(task, query_lower)
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_owned()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn extract_selection_line_ranges(editor: &Value) -> Vec<(usize, usize)> {
    let Some(selections) = editor.get("selections").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut ranges = Vec::with_capacity(selections.len());
    for sel in selections {
        let start_line = sel
            .pointer("/start/line")
            .and_then(Value::as_u64)
            .unwrap_or(1) as usize;
        let end_line_raw = sel
            .pointer("/end/line")
            .and_then(Value::as_u64)
            .unwrap_or(start_line as u64) as usize;
        let end_col = sel
            .pointer("/end/column")
            .and_then(Value::as_u64)
            .unwrap_or(1) as usize;
        let end_line = if end_line_raw > start_line && end_col == 1 {
            end_line_raw - 1
        } else {
            end_line_raw
        };
        ranges.push((start_line, end_line.max(start_line)));
    }
    ranges
}

/// Applies one incremental `winc/documentChanged` change (1-based line & 1-based char column).
fn apply_incremental_change(text: &mut String, change: &Value) {
    let Some(start_line) = change.pointer("/start/line").and_then(Value::as_u64) else {
        return;
    };
    let Some(start_col) = change.pointer("/start/column").and_then(Value::as_u64) else {
        return;
    };
    let Some(end_line) = change.pointer("/end/line").and_then(Value::as_u64) else {
        return;
    };
    let Some(end_col) = change.pointer("/end/column").and_then(Value::as_u64) else {
        return;
    };
    let Some(replacement) = change.get("text").and_then(Value::as_str) else {
        return;
    };

    let Some(start_byte) = line_col_to_byte(text, start_line as usize, start_col as usize) else {
        return;
    };
    let Some(end_byte) = line_col_to_byte(text, end_line as usize, end_col as usize) else {
        return;
    };
    if start_byte <= end_byte
        && end_byte <= text.len()
        && text.is_char_boundary(start_byte)
        && text.is_char_boundary(end_byte)
    {
        text.replace_range(start_byte..end_byte, replacement);
    }
}

fn line_col_to_byte(text: &str, line_1based: usize, col_1based: usize) -> Option<usize> {
    let target_line = line_1based.checked_sub(1)?;
    let target_col = col_1based.checked_sub(1)?;

    let mut cur_line = 0usize;
    let mut line_start_byte = 0usize;
    if target_line > 0 {
        for (byte_idx, ch) in text.char_indices() {
            if ch == '\n' {
                cur_line += 1;
                if cur_line == target_line {
                    line_start_byte = byte_idx + 1;
                    break;
                }
            }
        }
        if cur_line != target_line {
            return None;
        }
    }

    let line_slice = &text[line_start_byte..];
    let mut byte_in_line = 0usize;
    for (chars_seen, (rel_byte, ch)) in line_slice.char_indices().enumerate() {
        if chars_seen == target_col || ch == '\n' {
            return Some(line_start_byte + rel_byte);
        }
        byte_in_line = rel_byte + ch.len_utf8();
    }
    Some(line_start_byte + byte_in_line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io;
    use std::sync::{Arc, Mutex};

    struct SharedBuffer(Arc<Mutex<Vec<u8>>>);

    impl io::Write for SharedBuffer {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn test_app() -> (App, Arc<Mutex<Vec<u8>>>) {
        let out = Arc::new(Mutex::new(Vec::new()));
        let host = Host::new(SharedBuffer(Arc::clone(&out)));
        (App::new(host), out)
    }

    fn decode_frames(bytes: &[u8]) -> Vec<Value> {
        let mut cur = io::Cursor::new(bytes);
        let mut frames = Vec::new();
        while let Some(v) = crate::protocol::read_frame(&mut cur) {
            frames.push(v);
        }
        frames
    }

    #[test]
    fn incremental_change_handles_cjk_positions() {
        let mut text = "项目:\n  ☐ 中文任务\n".to_owned();
        let change = json!({
            "start": { "line": 2, "column": 5 },
            "end": { "line": 2, "column": 9 },
            "text": "完成测试"
        });
        apply_incremental_change(&mut text, &change);
        assert_eq!(text, "项目:\n  ☐ 完成测试\n");
    }

    #[test]
    fn completion_only_triggers_for_at_tags_and_replaces_at_cleanly() {
        let (mut app, _) = test_app();
        app.handle_notification(
            "winc/documentOpened",
            json!({
                "document": 1,
                "revision": 3,
                "name": "TODO",
                "text": "Work:\n  ☐ start task @ @hi user@start\n  ☐ 修复中文 @cr\n"
            }),
        );

        // Normal word `start` must return empty items.
        let res_word = app.on_completion(&json!({
            "document": 1,
            "revision": 3,
            "position": { "line": 2, "column": 10 },
            "trigger": "invoked"
        }));
        assert_eq!(res_word["items"].as_array().unwrap().len(), 0);

        // Email-like `user@start` must NOT trigger tag completion.
        let res_email = app.on_completion(&json!({
            "document": 1,
            "revision": 3,
            "position": { "line": 2, "column": 32 },
            "trigger": "invoked"
        }));
        assert_eq!(res_email["items"].as_array().unwrap().len(), 0);

        // Triggered on bare `@` (column 16 is `@`, cursor at column 17).
        let res_at = app.on_completion(&json!({
            "document": 1,
            "revision": 3,
            "position": { "line": 2, "column": 17 },
            "trigger": "character",
            "character": "@"
        }));
        let items_at = res_at["items"].as_array().unwrap();
        assert!(!items_at.is_empty());
        assert_eq!(
            items_at[0]["range"]["start"],
            json!({"line": 2, "column": 16})
        );
        assert_eq!(
            items_at[0]["range"]["end"],
            json!({"line": 2, "column": 17})
        );
        assert_eq!(items_at[0]["insertText"], json!("@critical"));

        // Invoked after `@hi` (columns 18..21): range must cover `@hi` so insertText `@high` never creates `@@high`.
        let res_hi = app.on_completion(&json!({
            "document": 1,
            "revision": 3,
            "position": { "line": 2, "column": 21 },
            "trigger": "invoked"
        }));
        let items_hi = res_hi["items"].as_array().unwrap();
        let high = items_hi
            .iter()
            .find(|i| i["label"] == "@high")
            .expect("@high candidate");
        assert_eq!(high["range"]["start"], json!({"line": 2, "column": 18}));
        assert_eq!(high["range"]["end"], json!({"line": 2, "column": 21}));
        assert_eq!(high["insertText"], json!("@high"));
        assert_eq!(high["filterText"], json!("@high"));

        // CJK characters before `@cr`: 1-based Unicode char columns (`  ☐ 修复中文 ` = 9 chars, `@` at col 10, cursor at col 13).
        let res_cjk = app.on_completion(&json!({
            "document": 1,
            "revision": 3,
            "position": { "line": 3, "column": 13 },
            "trigger": "invoked"
        }));
        let items_cjk = res_cjk["items"].as_array().unwrap();
        assert_eq!(
            items_cjk[0]["range"]["start"],
            json!({"line": 3, "column": 10})
        );
        assert_eq!(
            items_cjk[0]["range"]["end"],
            json!({"line": 3, "column": 13})
        );

        // Stale revision must return empty.
        let res_stale = app.on_completion(&json!({
            "document": 1,
            "revision": 2,
            "position": { "line": 2, "column": 21 },
            "trigger": "invoked"
        }));
        assert_eq!(res_stale["items"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn open_todo_asks_before_creating_and_respects_cancel_and_confirm() {
        let base = std::env::temp_dir().join(format!("winc_todo_pick_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let todo_path = base.join("TODO");

        let (mut app, out) = test_app();
        app.workspace_root = Some(base.clone());

        // Trigger open-todo when no TODO file exists -> must ask via winc/showPick and NOT create file.
        app.handle_notification("winc/action", json!({ "action": "open-todo" }));
        assert!(!todo_path.exists());
        let frames = decode_frames(&out.lock().unwrap());
        let pick_req = frames
            .iter()
            .find(|m| m.get("method") == Some(&json!("winc/showPick")))
            .expect("expected winc/showPick request");
        let req_id = pick_req["id"].as_u64().unwrap();

        // Dismiss with null -> still no file created.
        app.handle_response(req_id, Some(Value::Null), None);
        assert!(!todo_path.exists());

        // Trigger again and confirm index 0 -> creates file and opens it.
        out.lock().unwrap().clear();
        app.handle_notification("winc/action", json!({ "action": "open-todo" }));
        let frames2 = decode_frames(&out.lock().unwrap());
        let req_id2 = frames2
            .iter()
            .find(|m| m.get("method") == Some(&json!("winc/showPick")))
            .unwrap()["id"]
            .as_u64()
            .unwrap();
        app.handle_response(req_id2, Some(json!({ "index": 0 })), None);
        assert!(todo_path.is_file());

        let frames3 = decode_frames(&out.lock().unwrap());
        assert!(
            frames3
                .iter()
                .any(|m| m.get("method") == Some(&json!("winc/openFile")))
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn document_changed_updates_overview_incrementally_without_disk_rescan() {
        let (mut app, _) = test_app();
        let p_a = "/virtual/project-a";
        let p_b = "/virtual/project-b";
        let file_a = "/virtual/project-a/TODO";
        let file_b = "/virtual/project-b/TODO";
        let cfg = Config::default();

        let text_a = "A:\n  ☐ Task A\n";
        let text_b = "B:\n  ☐ Task B @critical\n";

        app.overview_open = true;
        app.projects_loaded = true;
        app.projects_bundles = vec![
            ProjectTodoBundle {
                project: ProjectInfo {
                    path: p_a.to_owned(),
                    remote: None,
                    name: "project-a".to_owned(),
                    pinned: false,
                    opened_at: None,
                    window: Some(1),
                },
                files: vec![DiskTodoFile {
                    path: file_a.to_owned(),
                    display: "TODO".to_owned(),
                    text: text_a.to_owned(),
                    parsed: ParsedDoc::parse(text_a, &cfg),
                }],
                open_count: 1,
                done_count: 0,
                cancelled_count: 0,
                doing_count: 0,
                critical_count: 0,
            },
            ProjectTodoBundle {
                project: ProjectInfo {
                    path: p_b.to_owned(),
                    remote: None,
                    name: "project-b".to_owned(),
                    pinned: false,
                    opened_at: None,
                    window: None,
                },
                files: vec![DiskTodoFile {
                    path: file_b.to_owned(),
                    display: "TODO".to_owned(),
                    text: text_b.to_owned(),
                    parsed: ParsedDoc::parse(text_b, &cfg),
                }],
                open_count: 1,
                done_count: 0,
                cancelled_count: 0,
                doing_count: 0,
                critical_count: 1,
            },
        ];

        app.handle_notification(
            "winc/documentOpened",
            json!({
                "document": 10,
                "revision": 1,
                "name": "TODO",
                "path": file_a,
                "text": text_a
            }),
        );
        app.handle_notification(
            "winc/documentChanged",
            json!({
                "document": 10,
                "revision": 2,
                "text": "A:\n  ☐ Task A @started(26-12-30 12:00)\n"
            }),
        );

        // Both bundles must remain intact (a full disk rescan would have dropped virtual dirs),
        // and project-a must reflect the live edit.
        assert_eq!(app.projects_bundles.len(), 2);
        let bundle_a = app
            .projects_bundles
            .iter()
            .find(|b| b.project.name == "project-a")
            .unwrap();
        let bundle_b = app
            .projects_bundles
            .iter()
            .find(|b| b.project.name == "project-b")
            .unwrap();
        assert_eq!(bundle_a.doing_count, 1);
        assert_eq!(bundle_b.critical_count, 1);
    }

    #[test]
    fn sidebar_renders_truncation_notice_when_embedded_scan_hits_limits() {
        let (mut app, out) = test_app();
        app.sidebar_open = true;
        app.embedded_truncated_by_files = true;
        app.embedded_truncated_by_matches = false;
        app.render_sidebar();

        let frames = decode_frames(&out.lock().unwrap());
        let render = frames
            .iter()
            .rfind(|m| m.get("method") == Some(&json!("winc/render")))
            .expect("winc/render frame");
        let serialized = render.to_string();
        assert!(serialized.contains("2000 files"));
        assert!(serialized.contains("Code (0+)"));
    }

    #[test]
    fn completion_handles_existing_args_custom_tags_missing_revision_and_crlf() {
        let (mut app, _) = test_app();
        app.handle_notification(
            "winc/documentOpened",
            json!({
                "document": 2,
                "revision": 4,
                "name": "TODO",
                "text": "Work:\r\n  ☐ @est(2h) @started(old) @client-hi @v1.2 @high\r\n"
            }),
        );

        // Inside `@es|t(2h)` (col 8 is after `s`): must NOT append duplicate `(30m)`.
        let res_est = app.on_completion(&json!({
            "document": 2,
            "revision": 4,
            "position": { "line": 2, "column": 8 },
            "trigger": "invoked"
        }));
        let items_est = res_est["items"].as_array().unwrap();
        assert!(!items_est.is_empty());
        assert!(items_est.iter().all(|i| {
            let ins = i["insertText"].as_str().unwrap();
            !ins.contains('(') && i["snippet"] == json!(false)
        }));
        assert_eq!(
            items_est[0]["range"]["start"],
            json!({"line": 2, "column": 5})
        );
        assert_eq!(
            items_est[0]["range"]["end"],
            json!({"line": 2, "column": 9})
        );

        // Inside `@sta|rted(old)` (col 18 is after `a`): range covers `@started`, insertText is `@started`.
        let res_started = app.on_completion(&json!({
            "document": 2,
            "revision": 4,
            "position": { "line": 2, "column": 18 },
            "trigger": "invoked"
        }));
        let items_started = res_started["items"].as_array().unwrap();
        let started = items_started
            .iter()
            .find(|i| i["label"] == "@started")
            .expect("@started name-only candidate");
        assert_eq!(started["insertText"], json!("@started"));
        assert_eq!(started["range"]["start"], json!({"line": 2, "column": 14}));
        assert_eq!(started["range"]["end"], json!({"line": 2, "column": 22}));

        // Custom hyphenated tag `@client-hi|` (col 38) and dotted `@v1.2|` (col 44) must return empty.
        let res_hyphen = app.on_completion(&json!({
            "document": 2,
            "revision": 4,
            "position": { "line": 2, "column": 38 },
            "trigger": "invoked"
        }));
        assert_eq!(res_hyphen["items"].as_array().unwrap().len(), 0);

        let res_dot = app.on_completion(&json!({
            "document": 2,
            "revision": 4,
            "position": { "line": 2, "column": 44 },
            "trigger": "invoked"
        }));
        assert_eq!(res_dot["items"].as_array().unwrap().len(), 0);

        // Middle of `@hi|gh` on CRLF line: range covers `@high` cleanly (`45..50`).
        let res_mid = app.on_completion(&json!({
            "document": 2,
            "revision": 4,
            "position": { "line": 2, "column": 48 },
            "trigger": "invoked"
        }));
        let items_mid = res_mid["items"].as_array().unwrap();
        assert_eq!(
            items_mid[0]["range"]["start"],
            json!({"line": 2, "column": 45})
        );
        assert_eq!(
            items_mid[0]["range"]["end"],
            json!({"line": 2, "column": 50})
        );

        // Missing or invalid revision must return empty.
        let res_missing_rev = app.on_completion(&json!({
            "document": 2,
            "position": { "line": 2, "column": 48 },
            "trigger": "invoked"
        }));
        assert_eq!(res_missing_rev["items"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn closing_old_workspace_doc_does_not_pollute_new_workspace_disk_todos() {
        let base = std::env::temp_dir().join(format!("winc_todo_ws_switch_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let ws_a = base.join("ws_a");
        let ws_b = base.join("ws_b");
        fs::create_dir_all(&ws_a).unwrap();
        fs::create_dir_all(&ws_b).unwrap();
        let a_file = ws_a.join("sample.todo");
        fs::write(&a_file, "A:\n  ☐ Old task\n").unwrap();

        let (mut app, out) = test_app();
        app.handle_notification(
            "winc/workspaceChanged",
            json!({ "path": ws_a.to_string_lossy() }),
        );
        app.handle_notification(
            "winc/documentOpened",
            json!({
                "document": 1,
                "revision": 1,
                "name": "sample.todo",
                "path": a_file.to_string_lossy(),
                "text": "A:\n  ☐ Old task\n"
            }),
        );
        // Switch to empty workspace B, then close A's document.
        app.handle_notification(
            "winc/workspaceChanged",
            json!({ "path": ws_b.to_string_lossy() }),
        );
        app.handle_notification("winc/documentClosed", json!({ "document": 1 }));

        assert!(app.disk_todos.is_empty());

        out.lock().unwrap().clear();
        app.handle_notification("winc/action", json!({ "action": "open-todo" }));
        let frames = decode_frames(&out.lock().unwrap());
        // Must prompt to create in ws_b, NOT open ws_a/sample.todo.
        assert!(
            frames
                .iter()
                .any(|m| m.get("method") == Some(&json!("winc/showPick")))
        );
        assert!(
            !frames
                .iter()
                .any(|m| m.get("method") == Some(&json!("winc/openFile")))
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn overview_ignores_remote_docs_and_deduplicates_normalized_paths_and_partial_subtrees() {
        let base = std::env::temp_dir().join(format!("winc_todo_ov_edge_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let proj = base.join("mono");
        let sub = proj.join("sub");
        fs::create_dir_all(&sub).unwrap();
        let root_todo = proj.join("TODO");
        let sub_todo = sub.join("sub.todo");
        fs::write(&root_todo, "Root:\n  ☐ Root item @critical\n").unwrap();
        fs::write(&sub_todo, "Sub:\n  ☐ Sub item\n").unwrap();

        let (mut app, _) = test_app();
        let cfg = Config::default();
        app.overview_open = true;
        app.projects_loaded = true;
        app.projects_list = vec![ProjectInfo {
            path: proj.to_string_lossy().into_owned(),
            remote: None,
            name: "mono".to_owned(),
            pinned: false,
            opened_at: None,
            window: Some(1),
        }];
        app.rescan_projects_bundles();
        assert_eq!(app.projects_bundles[0].files.len(), 2);
        assert_eq!(app.projects_bundles[0].critical_count, 1);

        // Opening equivalent `./TODO` must update in-place without duplicating.
        let dot_path = proj.join(".").join("TODO").to_string_lossy().into_owned();
        app.handle_notification(
            "winc/documentOpened",
            json!({
                "document": 5,
                "revision": 1,
                "name": "TODO",
                "path": dot_path,
                "text": "Root:\n  ☐ Root item @critical\n"
            }),
        );
        assert_eq!(app.projects_bundles[0].files.len(), 2);
        assert_eq!(app.projects_bundles[0].critical_count, 1);

        // Opening a REMOTE document with the exact same path must NOT touch local overview bundle.
        app.handle_notification(
            "winc/documentOpened",
            json!({
                "document": 6,
                "revision": 1,
                "name": "TODO",
                "path": root_todo.to_string_lossy(),
                "remote": "ssh://devbox",
                "text": "Remote:\n  ☐ Remote crit 1 @critical\n  ☐ Remote crit 2 @critical\n"
            }),
        );
        assert_eq!(app.projects_bundles[0].files.len(), 2);
        assert_eq!(app.projects_bundles[0].critical_count, 1);

        // Setting workspace to the `sub` subdir and rescanning must preserve sibling `mono/TODO`.
        app.handle_notification(
            "winc/workspaceChanged",
            json!({ "path": sub.to_string_lossy() }),
        );
        assert_eq!(app.projects_bundles[0].files.len(), 2);
        assert_eq!(app.projects_bundles[0].critical_count, 1);

        // Adding/removing folders refreshes overview without error.
        let _ = cfg;
        app.handle_notification(
            "winc/foldersChanged",
            json!({ "folders": [{ "path": proj.to_string_lossy() }] }),
        );
        assert_eq!(app.projects_bundles[0].files.len(), 2);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn single_file_embedded_rescan_defers_when_hidden_and_coalesces_in_background() {
        let base =
            std::env::temp_dir().join(format!("winc_todo_emb_single_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let big = base.join("big.rs");
        let small = base.join("small.rs");
        fs::write(&small, "// TODO: small item\n").unwrap();
        fs::write(&big, "// TODO: initial\n").unwrap();

        let out = Arc::new(Mutex::new(Vec::new()));
        let host = Host::new(SharedBuffer(Arc::clone(&out)));
        let (tx, rx) = crate::protocol::event_channel();
        let mut app = App::with_event_tx(host, tx);

        // Initial workspace change triggers 1 background scan.
        app.handle_notification(
            "winc/workspaceChanged",
            json!({ "path": base.to_string_lossy() }),
        );
        assert_eq!(app.embedded_full_scan_count, 1);
        let Incoming::EmbeddedScanComplete { generation, result } =
            rx.recv_timeout(Duration::from_secs(5)).unwrap()
        else {
            panic!("expected initial EmbeddedScanComplete");
        };
        app.handle_embedded_scan_complete(generation, result);
        assert!(!app.embedded_truncated_by_matches);
        assert_eq!(
            app.embedded_files
                .iter()
                .map(|f| f.items.len())
                .sum::<usize>(),
            2
        );

        // Save big.rs with 600 TODOs while sidebar is closed -> clamps to 500 in O(1), ZERO full rescans.
        let many: String = (0..600).map(|i| format!("// TODO: item {i}\n")).collect();
        fs::write(&big, &many).unwrap();
        app.handle_notification(
            "winc/documentSaved",
            json!({ "path": big.to_string_lossy() }),
        );
        let total_after_big: usize = app.embedded_files.iter().map(|f| f.items.len()).sum();
        assert_eq!(total_after_big, MAX_TOTAL_MATCHES);
        assert!(app.embedded_truncated_by_matches);
        assert_eq!(app.embedded_full_scan_count, 1);

        // Shrink big.rs back to 1 TODO and send 3 rapid saves while Code tab is NOT open ->
        // must NOT trigger any full workspace scan on the message loop, only mark dirty.
        fs::write(&big, "// TODO: trimmed\n").unwrap();
        for _ in 0..3 {
            app.handle_notification(
                "winc/documentSaved",
                json!({ "path": big.to_string_lossy() }),
            );
        }
        assert_eq!(app.embedded_full_scan_count, 1);
        assert!(app.embedded_dirty);

        // Open sidebar and switch to Code tab (tab 3) -> flushes dirty state with 1 background scan.
        app.handle_notification("winc/pageOpened", json!({ "page": SIDEBAR_PAGE_ID }));
        assert_eq!(app.embedded_full_scan_count, 1); // still on tab 0 (Doing)
        app.handle_notification(
            "winc/change",
            json!({ "page": SIDEBAR_PAGE_ID, "id": "todo-tabs", "selected": 3 }),
        );
        assert_eq!(app.embedded_full_scan_count, 2);
        assert!(app.embedded_worker_gen.is_some());

        // While scan #2 is in flight, multiple saves record dirty paths without spawning extra threads.
        app.handle_notification(
            "winc/documentSaved",
            json!({ "path": big.to_string_lossy() }),
        );
        app.handle_notification(
            "winc/documentSaved",
            json!({ "path": small.to_string_lossy() }),
        );
        assert_eq!(app.embedded_full_scan_count, 2);
        assert_eq!(app.embedded_dirty_paths.len(), 2);

        // Deliver scan #2 completion -> applies result + re-applies dirty paths, and since scan #2
        // itself saw the trimmed workspace (not truncated), no redundant scan #3 is needed.
        let Incoming::EmbeddedScanComplete { generation, result } =
            rx.recv_timeout(Duration::from_secs(5)).unwrap()
        else {
            panic!("expected scan #2 EmbeddedScanComplete");
        };
        app.handle_embedded_scan_complete(generation, result);
        assert_eq!(app.embedded_full_scan_count, 2);
        assert_eq!(
            app.embedded_files
                .iter()
                .map(|f| f.items.len())
                .sum::<usize>(),
            2
        );
        assert!(!app.embedded_truncated_by_matches);
        assert!(!app.embedded_truncated_by_files);

        // Stale-generation completion must be discarded cleanly.
        app.handle_embedded_scan_complete(
            generation.wrapping_sub(1),
            EmbeddedScanResult {
                files: Vec::new(),
                files_scanned: 2000,
                total_matches: 500,
                truncated_by_files: true,
                truncated_by_matches: true,
            },
        );
        assert!(!app.embedded_truncated_by_files);
        assert_eq!(app.embedded_files.len(), 2);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn overview_preserves_open_buffer_absent_from_disk_across_rescan_and_folders_changed() {
        let base = std::env::temp_dir().join(format!("winc_todo_ov_mem_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let disk_todo = base.join("TODO");
        let ghost_todo = base.join("unsaved.todo");
        fs::write(&disk_todo, "Disk:\n  ☐ Disk crit @critical\n").unwrap();

        let (mut app, _) = test_app();
        app.overview_open = true;
        app.projects_loaded = true;
        app.workspace_root = Some(base.clone());
        app.projects_list = vec![ProjectInfo {
            path: base.to_string_lossy().into_owned(),
            remote: None,
            name: "demo".to_owned(),
            pinned: false,
            opened_at: None,
            window: Some(1),
        }];
        app.rescan_projects_bundles();
        assert_eq!(app.projects_bundles[0].critical_count, 1);

        // Open a todo buffer whose path does not exist on disk.
        app.handle_notification(
            "winc/documentOpened",
            json!({
                "document": 42,
                "revision": 1,
                "name": "unsaved.todo",
                "path": ghost_todo.to_string_lossy(),
                "text": "Memory:\n  ☐ Unsaved crit @critical\n"
            }),
        );
        assert_eq!(app.projects_bundles[0].critical_count, 2);

        // Full rescan and foldersChanged must both preserve the open in-memory buffer.
        app.handle_notification("winc/filesChanged", json!({ "rescan": true }));
        assert_eq!(app.projects_bundles[0].critical_count, 2);

        app.handle_notification("winc/foldersChanged", json!({ "folders": [] }));
        assert_eq!(app.projects_bundles[0].critical_count, 2);

        // Manual refresh / rescan_projects_bundles must also preserve it.
        app.rescan_projects_bundles();
        assert_eq!(app.projects_bundles[0].critical_count, 2);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn remote_docs_do_not_shadow_local_sidebar_todos_or_match_active_file_only_code() {
        let base =
            std::env::temp_dir().join(format!("winc_todo_remote_iso_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let local_todo = base.join("TODO");
        let local_code = base.join("main.rs");
        fs::write(&local_todo, "Local:\n  ☐ Local task @critical\n").unwrap();
        fs::write(&local_code, "// TODO: local code todo\n").unwrap();

        let (mut app, out) = test_app();
        app.handle_notification(
            "winc/workspaceChanged",
            json!({ "path": base.to_string_lossy() }),
        );
        // Open a REMOTE todo with the exact same path string as local_todo.
        app.handle_notification(
            "winc/documentOpened",
            json!({
                "document": 99,
                "revision": 1,
                "name": "TODO",
                "path": local_todo.to_string_lossy(),
                "remote": "ssh://remote-host",
                "text": "Remote:\n  ☐ Remote task\n"
            }),
        );
        let sources = app.unified_todo_sources();
        assert_eq!(sources.len(), 2);
        assert!(
            sources
                .iter()
                .any(|s| s.document.is_none() && s.parsed.critical_tasks().len() == 1)
        );

        // Activate a REMOTE editor with the exact same path string as local_code + enable Active file only.
        app.sidebar_open = true;
        app.sidebar_tab = 3;
        app.embedded_active_only = true;
        out.lock().unwrap().clear();
        app.handle_notification(
            "winc/activeEditorChanged",
            json!({
                "path": local_code.to_string_lossy(),
                "remote": "ssh://remote-host"
            }),
        );
        assert!(app.active_file_path.is_none());
        let frames = decode_frames(&out.lock().unwrap());
        let render = frames
            .iter()
            .rfind(|m| m.get("method") == Some(&json!("winc/render")))
            .expect("sidebar render");
        assert!(!render.to_string().contains("local code todo"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn in_flight_untruncated_scan_does_not_overwrite_concurrent_save() {
        let base = std::env::temp_dir().join(format!("winc_todo_race_save_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let file_a = base.join("a.rs");
        fs::write(&file_a, "// TODO: old snapshot\n").unwrap();

        let out = Arc::new(Mutex::new(Vec::new()));
        let host = Host::new(SharedBuffer(Arc::clone(&out)));
        let (tx, rx) = crate::protocol::event_channel();
        let mut app = App::with_event_tx(host, tx);

        // 1. Start initial untruncated background scan; wait until stale snapshot is ready in `rx`
        //    without delivering it to `app` yet (simulates background scan still in flight).
        app.handle_notification(
            "winc/workspaceChanged",
            json!({ "path": base.to_string_lossy() }),
        );
        let Incoming::EmbeddedScanComplete { generation, result } =
            rx.recv_timeout(Duration::from_secs(5)).unwrap()
        else {
            panic!("expected stale EmbeddedScanComplete");
        };
        assert_eq!(result.files[0].items[0].text, "old snapshot");
        assert!(!app.embedded_truncated_by_files && !app.embedded_truncated_by_matches);

        // 2. User edits & saves `a.rs` with new TODO while initial scan has not completed yet.
        fs::write(&file_a, "// TODO: brand new todo\n").unwrap();
        app.handle_notification(
            "winc/documentSaved",
            json!({ "path": file_a.to_string_lossy() }),
        );
        assert_eq!(app.embedded_files[0].items[0].text, "brand new todo");

        // 3. Stale scan completes -> must NOT overwrite the freshly saved TODO.
        app.handle_embedded_scan_complete(generation, result);
        assert_eq!(app.embedded_files.len(), 1);
        assert_eq!(app.embedded_files[0].items[0].text, "brand new todo");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn rapid_full_rescans_cancel_and_coalesce_to_single_worker() {
        let base =
            std::env::temp_dir().join(format!("winc_todo_single_worker_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        fs::write(base.join("a.rs"), "// TODO: initial\n").unwrap();

        let out = Arc::new(Mutex::new(Vec::new()));
        let host = Host::new(SharedBuffer(Arc::clone(&out)));
        let (tx, rx) = crate::protocol::event_channel();
        let mut app = App::with_event_tx(host, tx);

        // Trigger initial scan (worker #1).
        app.handle_notification(
            "winc/workspaceChanged",
            json!({ "path": base.to_string_lossy() }),
        );
        assert_eq!(app.embedded_full_scan_count, 1);
        let worker1_cancel = Arc::clone(app.embedded_scan_cancel.as_ref().unwrap());
        let Incoming::EmbeddedScanComplete {
            generation: g1,
            result: r1,
        } = rx.recv_timeout(Duration::from_secs(5)).unwrap()
        else {
            panic!("expected worker #1 EmbeddedScanComplete");
        };

        // Trigger 3 rapid full rescans before worker #1 finishes -> must cancel worker #1 and
        // NOT spawn parallel threads.
        fs::write(base.join("a.rs"), "// TODO: latest\n").unwrap();
        app.rescan_embedded();
        app.rescan_embedded();
        app.rescan_embedded();
        assert_eq!(app.embedded_full_scan_count, 1);
        assert!(worker1_cancel.load(Ordering::Relaxed));
        assert!(app.embedded_rescan_queued);

        // Delivering cancelled worker #1 discards its stale result and launches ONE coalesced worker #2.
        app.handle_embedded_scan_complete(g1, r1);
        assert_eq!(app.embedded_full_scan_count, 2);
        let Incoming::EmbeddedScanComplete {
            generation: g2,
            result: r2,
        } = rx.recv_timeout(Duration::from_secs(5)).unwrap()
        else {
            panic!("expected worker #2 EmbeddedScanComplete");
        };
        app.handle_embedded_scan_complete(g2, r2);
        assert_eq!(app.embedded_files[0].items[0].text, "latest");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn two_phase_dirty_replay_frees_quota_before_reapplying_growing_files() {
        let base = std::env::temp_dir().join(format!("winc_todo_two_phase_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        // Name the growing file lexicographically BEFORE the shrinking file to catch order bugs.
        let grow = base.join("a_grow.rs");
        let shrink = base.join("z_shrink.rs");
        fs::write(&grow, "// TODO: grow-1\n").unwrap();
        let initial_499: String = (0..499).map(|i| format!("// TODO: shrink-{i}\n")).collect();
        fs::write(&shrink, &initial_499).unwrap();

        let out = Arc::new(Mutex::new(Vec::new()));
        let host = Host::new(SharedBuffer(Arc::clone(&out)));
        let (tx, rx) = crate::protocol::event_channel();
        let mut app = App::with_event_tx(host, tx);

        // Background scan captures exact 500-match (1 + 499), untruncated snapshot.
        app.handle_notification(
            "winc/workspaceChanged",
            json!({ "path": base.to_string_lossy() }),
        );
        let Incoming::EmbeddedScanComplete { generation, result } =
            rx.recv_timeout(Duration::from_secs(5)).unwrap()
        else {
            panic!("expected 500-match snapshot");
        };
        assert_eq!(result.total_matches, MAX_TOTAL_MATCHES);
        assert!(!result.truncated_by_matches);
        assert!(!result.truncated_by_files);

        // During scan: a_grow grows 1 -> 2, z_shrink shrinks 499 -> 0 (final total = 2).
        fs::write(&grow, "// TODO: grow-1\n// TODO: grow-2\n").unwrap();
        fs::write(&shrink, "fn clean() {}\n").unwrap();
        app.handle_notification(
            "winc/documentSaved",
            json!({ "path": grow.to_string_lossy() }),
        );
        app.handle_notification(
            "winc/documentSaved",
            json!({ "path": shrink.to_string_lossy() }),
        );

        // Deliver the 500-match snapshot -> two-phase replay must yield 2 matches and NOT truncate.
        app.handle_embedded_scan_complete(generation, result);
        let total: usize = app.embedded_files.iter().map(|f| f.items.len()).sum();
        assert_eq!(total, 2);
        assert!(!app.embedded_truncated_by_matches);
        assert!(!app.embedded_truncated_by_files);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn parent_without_a_timer_shows_only_active_branches_and_never_adds_a_badge() {
        let (mut app, out) = test_app();
        app.sidebar_open = true;
        app.handle_notification(
            "winc/documentOpened",
            json!({
                "document": 7, "revision": 1, "name": "TODO", "path": "/virtual/TODO",
                "text": "☐ 迁移\n    ☐ 设备\n        ☐ 绑定 @started(26-12-31 14:13)\n    ☐ 未开始"
            }),
        );
        let frames = decode_frames(&out.lock().unwrap());
        let badge = frames
            .iter()
            .find(|m| m["method"] == "winc/setBadge")
            .unwrap();
        assert_eq!(badge["params"]["badge"], 1);
        let render = frames
            .iter()
            .find(|m| m["method"] == "winc/render")
            .unwrap();
        let tabs = render["params"]["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["id"] == "todo-tabs")
            .unwrap();
        assert_eq!(tabs["titles"][0], "Doing (1)");
        let root = &tabs["children"][0]["items"][0];
        assert_eq!(root["text"], "迁移");
        assert_eq!(root["items"].as_array().unwrap().len(), 1);
        assert_eq!(root["items"][0]["items"][0]["text"], "绑定");
        assert!(root["detail"].as_str().unwrap().contains(" · 0/3 · "));

        out.lock().unwrap().clear();
        app.handle_notification("winc/documentChanged", json!({
            "document": 7, "revision": 2, "text": "☐ 迁移\n    ☐ 设备\n        ☐ 绑定\n    ☐ 未开始"
        }));
        assert!(!app.sidebar_targets.contains_key("doing-doc-7-1"));
        assert!(app.status_target.is_none());
        assert!(
            decode_frames(&out.lock().unwrap())
                .iter()
                .any(|m| m["method"] == "winc/setBadge" && m["params"]["badge"].is_null())
        );
    }

    #[test]
    fn manual_doing_uses_merged_time_across_editor_sidebar_and_status() {
        let (mut app, out) = test_app();
        app.sidebar_open = true;
        app.handle_notification("winc/documentOpened", json!({
            "document": 8, "revision": 1, "name": "TODO", "path": "/virtual/TODO",
            "text": "☐ 迁移 @doing\n    ✔ A @started(26-12-31 10:00) @done(26-12-31 10:30)\n    ✔ B @started(26-12-31 10:20) @done(26-12-31 11:00)"
        }));
        let frames = decode_frames(&out.lock().unwrap());
        let params =
            |method: &str| &frames.iter().find(|m| m["method"] == method).unwrap()["params"];
        assert_eq!(params("winc/setStatus")["text"], "▶ 迁移 (2/2) · 1h");
        let note = &params("winc/setDecorations")["items"][0];
        assert_eq!(note["text"], "▶ 1h · 2/2 (100%)");
        assert!(note["tooltip"].as_str().unwrap().contains("1h"));
        let tabs = params("winc/render")["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["id"] == "todo-tabs")
            .unwrap();
        assert!(
            tabs["children"][0]["items"][0]["detail"]
                .as_str()
                .unwrap()
                .starts_with("1h · ")
        );
    }

    #[test]
    fn tree_clicks_and_status_reveal_task_text_even_on_repeated_clicks() {
        let (mut app, out) = test_app();
        app.sidebar_open = true;
        app.handle_notification(
            "winc/documentOpened",
            json!({
                "document": 7, "revision": 1, "name": "TODO", "path": "/virtual/TODO",
                "text": "☐ 父任务 @doing\r\n\t[ ]  @high 子任务\r\n    ☐ 高优 @critical"
            }),
        );
        app.handle_notification(
            "winc/change",
            json!({
                "page": "sidebar", "id": "todo-tabs", "property": "selected", "value": 2
            }),
        );
        assert_eq!(app.sidebar_tab, 2);
        out.lock().unwrap().clear();
        for (property, value) in [
            ("selected", json!("doing-doc-7-1")),
            ("expanded", json!(true)),
        ] {
            app.handle_notification(
                "winc/change",
                json!({
                    "page": "sidebar", "id": "todo-tree-doing", "property": property, "value": value
                }),
            );
        }
        assert!(out.lock().unwrap().is_empty());
        for (tree, item, line, column) in [
            ("doing", "doing-doc-7-1", 1, 3),
            ("doing", "doing-doc-7-2", 2, 13),
            ("doing", "doing-doc-7-2", 2, 13),
            ("critical", "crit-doc-7-3", 3, 7),
            ("files", "ftask-doc-7-2", 2, 13),
        ] {
            out.lock().unwrap().clear();
            app.handle_notification(
                "winc/click",
                json!({
                    "page": "sidebar", "id": format!("todo-tree-{tree}"), "item": item
                }),
            );
            let frames = decode_frames(&out.lock().unwrap());
            assert_eq!(frames.len(), 2, "{item}");
            assert_eq!(frames[0]["method"], "winc/openFile");
            assert_eq!(
                frames[0]["params"],
                json!({
                    "path": normalize_path_str("/virtual/TODO"), "line": line, "column": column, "view": "text"
                })
            );
            assert_eq!(frames[1]["method"], "winc/setSelection");
            let position = json!({"line": line, "column": column});
            assert_eq!(
                frames[1]["params"],
                json!({
                    "document": 7, "revision": 1,
                    "selections": [{"start": position, "end": position}]
                })
            );
        }
        out.lock().unwrap().clear();
        app.handle_notification("winc/statusClicked", json!({"id": STATUS_ID}));
        let frames = decode_frames(&out.lock().unwrap());
        assert_eq!(frames[0]["params"]["column"], 3);
        assert_eq!(frames[1]["method"], "winc/setSelection");
    }

    #[test]
    fn only_the_latest_acknowledged_jump_marks_the_line_and_expires_without_a_timer() {
        let (mut app, out) = test_app();
        app.sidebar_open = true;
        app.handle_notification(
            "winc/documentOpened",
            json!({
                "document": 3, "revision": 42, "path": null, "remote": null,
                "text": "☐ Parent @doing\n    ☐ Child"
            }),
        );
        let click = |app: &mut App, line| {
            out.lock().unwrap().clear();
            app.handle_notification("winc/click",json!({
                "page": "sidebar", "id": "todo-tree-doing", "item": format!("doing-doc-3-{line}")
            }));
            let messages = decode_frames(&out.lock().unwrap());
            assert!(!messages.iter().any(|m| m["method"] == "winc/openFile"));
            let req = messages.last().unwrap();
            assert_eq!(req["method"], "winc/setSelection");
            assert_eq!(req["params"]["revision"], 42);
            out.lock().unwrap().clear();
            req["id"].as_u64().unwrap()
        };
        let old = click(&mut app, 1);
        let new = click(&mut app, 2);
        app.handle_response(old, Some(json!({"applied":true})), None);
        assert!(out.lock().unwrap().is_empty());
        app.handle_response(new, Some(json!({"applied":true})), None);
        let frame = &decode_frames(&out.lock().unwrap())[0];
        assert_eq!(frame["method"], "winc/setDecorations");
        let notes = &frame["params"]["items"];
        assert!(!notes[0]["text"].as_str().unwrap().contains('◀'));
        assert_eq!(notes[1]["text"], "◀");
        assert_eq!(notes[1]["color"], "accent");
        assert!(notes[1]["menu"].is_array());
        out.lock().unwrap().clear();
        app.next_timer_refresh = Instant::now() + Duration::from_secs(30);
        app.jump_marker.as_mut().unwrap().until = Instant::now();
        app.on_tick();
        let restored = decode_frames(&out.lock().unwrap());
        assert_eq!(restored[0]["method"], "winc/setDecorations");
        assert!(!restored[0].to_string().contains('◀'));
        let denied = click(&mut app, 2);
        app.handle_response(denied, None, Some(json!({"code": -32010})));
        let warning = &decode_frames(&out.lock().unwrap())[0];
        assert_eq!(warning["method"], "winc/notify");
        assert!(
            warning["params"]["message"]
                .as_str()
                .unwrap()
                .contains("line 2")
        );
        assert!(app.jump_marker.is_none());
        let stale = click(&mut app, 2);
        app.handle_notification(
            "winc/documentChanged",
            json!({
                "document":3,"revision":43,"text":"☐ Edited"
            }),
        );
        out.lock().unwrap().clear();
        app.handle_response(stale, Some(json!({"applied":true})), None);
        assert!(out.lock().unwrap().is_empty());
    }

    #[test]
    fn remote_tasks_keep_their_winc_file_reference_and_do_not_open_a_local_path() {
        let (mut app, out) = test_app();
        app.sidebar_open = true;
        let remote = json!({"host": "dev", "path": "/project/TODO"});
        app.handle_notification(
            "winc/documentOpened",
            json!({
                "document": 9, "revision": 4, "path": null, "remote": remote,
                "name":"TODO", "text":"☐ Parent @doing\n    ☐ Child"
            }),
        );
        out.lock().unwrap().clear();
        app.handle_notification(
            "winc/click",
            json!({
                "page":"sidebar", "id":"todo-tree-doing", "item":"doing-doc-9-2"
            }),
        );
        let messages = decode_frames(&out.lock().unwrap());
        assert_eq!(
            messages[0]["params"],
            json!({
                "view":"text","remote":remote,"line":2,"column":7
            })
        );
        assert_eq!(messages[1]["params"]["document"], 9);
        assert_eq!(messages[1]["params"]["revision"], 4);
    }

    #[test]
    fn nested_todos_render_multi_level_files_doing_subtasks_breadcrumbs_and_parent_decorations() {
        let (mut app, out) = test_app();
        app.sidebar_open = true;
        let text = "\
☐ 一级todo @started(26-12-31 10:46)
    ✔ 1.1 @done(26-12-31 10:48)
    ☐ 1.2 @started(26-12-31 10:49)
        ☐ 1.2.1 @critical
        ☐ 1.2.2
☐ 2# @started(26-12-31 10:46)
    ☐ 2.1
";
        app.handle_notification(
            "winc/documentOpened",
            json!({
                "document": 7,
                "revision": 1,
                "name": "TODO",
                "path": "/virtual/TODO",
                "text": text
            }),
        );

        let frames = decode_frames(&out.lock().unwrap());

        // 1. Check inline decorations: line 1 has subtask progress 1/4 (25%) and complete-subtree + add-subtask menu items.
        let deco = frames
            .iter()
            .rfind(|m| m.get("method") == Some(&json!("winc/setDecorations")))
            .expect("setDecorations frame");
        let deco_items = deco["params"]["items"].as_array().unwrap();
        let line1_deco = deco_items
            .iter()
            .find(|i| i["line"] == json!(1))
            .expect("line 1 decoration");
        assert!(line1_deco["text"].as_str().unwrap().contains("1/4 (25%)"));
        let line1_menu = line1_deco["menu"].as_array().unwrap();
        assert!(
            line1_menu
                .iter()
                .any(|m| m["id"] == json!("complete-subtree"))
        );
        assert!(line1_menu.iter().any(|m| m["id"] == json!("add-subtask")));

        // 2. Check status bar includes parent subtask progress `(1/4)`.
        let status = frames
            .iter()
            .rfind(|m| m.get("method") == Some(&json!("winc/setStatus")))
            .expect("setStatus frame");
        assert!(status["params"]["text"].as_str().unwrap().contains("(1/4)"));

        // 3. Check sidebar render:
        let render = frames
            .iter()
            .rfind(|m| m.get("method") == Some(&json!("winc/render")))
            .expect("winc/render frame");
        let tabs = render["params"]["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["id"] == json!("todo-tabs"))
            .expect("todo-tabs");
        let children = tabs["children"].as_array().unwrap();

        // 3a. Doing tab: 2 top-level roots (`一级todo`, `2#`) — `1.2` is nested under `一级todo`, NOT duplicated at top level!
        let doing_tree = children[0]["items"].as_array().unwrap();
        assert_eq!(doing_tree.len(), 2);
        assert_eq!(doing_tree[0]["text"], json!("一级todo"));
        let sub_under_root = doing_tree[0]["items"].as_array().unwrap();
        // `1.1` is Done (hidden in Doing), so only `1.2` appears under `一级todo`, with `1.2.1` & `1.2.2` nested under `1.2`.
        assert_eq!(sub_under_root.len(), 1);
        assert_eq!(sub_under_root[0]["text"], json!("1.2"));
        assert_eq!(sub_under_root[0]["icon"], json!("winc:run"));
        let grand_under_12 = sub_under_root[0]["items"].as_array().unwrap();
        assert_eq!(grand_under_12.len(), 2);
        assert_eq!(grand_under_12[0]["text"], json!("1.2.1"));
        assert_eq!(grand_under_12[1]["text"], json!("1.2.2"));
        // Tab title still reports all 3 doing tasks (`一级todo`, `1.2`, `2#`).
        assert_eq!(tabs["titles"][0], json!("Doing (3)"));

        // 3b. Critical tab: `1.2.1` carries full parent breadcrumb `一级todo / 1.2 · TODO`.
        let crit_tree = children[1]["items"].as_array().unwrap();
        assert_eq!(crit_tree.len(), 1);
        assert_eq!(crit_tree[0]["text"], json!("1.2.1"));
        assert!(
            crit_tree[0]["detail"]
                .as_str()
                .unwrap()
                .contains("一级todo / 1.2")
        );

        // 3c. Files tab: multi-level tree under file node (`一级todo -> 1.2 -> [1.2.1, 1.2.2]`).
        let files_tree = children[2]["children"][1]["items"].as_array().unwrap();
        assert_eq!(files_tree.len(), 1);
        let root_tasks = files_tree[0]["items"].as_array().unwrap();
        assert_eq!(root_tasks.len(), 2);
        assert_eq!(root_tasks[0]["text"], json!("一级todo"));
        assert_eq!(root_tasks[0]["items"][0]["text"], json!("1.2"));
        assert_eq!(
            root_tasks[0]["items"][0]["items"].as_array().unwrap().len(),
            2
        );

        // 4. Filter by leaf `1.2.2` preserves ancestor chain in both Doing and Files views.
        out.lock().unwrap().clear();
        app.handle_notification(
            "winc/input",
            json!({ "page": SIDEBAR_PAGE_ID, "id": "todo-filter", "value": "1.2.2" }),
        );
        let filtered_frames = decode_frames(&out.lock().unwrap());
        let filtered_render = filtered_frames
            .iter()
            .rfind(|m| m.get("method") == Some(&json!("winc/render")))
            .expect("filtered render");
        let f_tabs = filtered_render["params"]["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["id"] == json!("todo-tabs"))
            .unwrap();
        let f_doing = f_tabs["children"][0]["items"].as_array().unwrap();
        assert_eq!(f_doing.len(), 1);
        assert_eq!(f_doing[0]["text"], json!("一级todo"));
        assert_eq!(f_doing[0]["items"][0]["text"], json!("1.2"));
        assert_eq!(f_doing[0]["items"][0]["items"][0]["text"], json!("1.2.2"));
        let f_files = f_tabs["children"][2]["children"][1]["items"]
            .as_array()
            .unwrap();
        assert_eq!(f_files[0]["items"][0]["text"], json!("一级todo"));
        assert_eq!(
            f_files[0]["items"][0]["items"][0]["items"][0]["text"],
            json!("1.2.2")
        );
    }

    #[test]
    fn overview_renders_nested_task_tree_and_expandable_all_doing() {
        let (mut app, out) = test_app();
        app.workspace_root = Some(PathBuf::from("/virtual/proj"));
        let cfg = Config::default();
        let text = "\
☐ 一级todo @started(26-12-31 10:46)
    ☐ 1.1
    ☐ 1.2
        ☐ 1.2.1 @critical
";
        app.overview_open = true;
        app.projects_loaded = true;
        app.projects_bundles = vec![ProjectTodoBundle {
            project: ProjectInfo {
                path: "/virtual/proj".to_owned(),
                remote: None,
                name: "proj".to_owned(),
                pinned: false,
                opened_at: None,
                window: Some(1),
            },
            files: vec![DiskTodoFile {
                path: "/virtual/proj/TODO".to_owned(),
                display: "TODO".to_owned(),
                text: text.to_owned(),
                parsed: ParsedDoc::parse(text, &cfg),
            }],
            open_count: 4,
            done_count: 0,
            cancelled_count: 0,
            doing_count: 1,
            critical_count: 1,
        }];
        app.render_overview();

        let frames = decode_frames(&out.lock().unwrap());
        let render = frames
            .iter()
            .rfind(|m| m.get("method") == Some(&json!("winc/render")))
            .expect("overview render");
        let tabs = render["params"]["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["id"] == json!("ov-tabs"))
            .unwrap();
        let children = tabs["children"].as_array().unwrap();

        // Projects tab: proj -> TODO -> 一级todo -> [1.1, 1.2 -> [1.2.1]]
        let proj_tree = children[0]["items"].as_array().unwrap();
        let file_items = proj_tree[0]["items"][0]["items"].as_array().unwrap();
        assert_eq!(file_items.len(), 1);
        assert_eq!(file_items[0]["text"], json!("一级todo"));
        assert_eq!(file_items[0]["items"].as_array().unwrap().len(), 2);
        assert_eq!(
            file_items[0]["items"][1]["items"][0]["text"],
            json!("1.2.1")
        );

        // All Doing tab: expandable subtasks under 一级todo
        let all_doing = children[1]["items"].as_array().unwrap();
        assert_eq!(all_doing.len(), 1);
        assert_eq!(all_doing[0]["text"], json!("一级todo"));
        assert_eq!(all_doing[0]["items"].as_array().unwrap().len(), 2);
        assert_eq!(all_doing[0]["items"][1]["items"][0]["text"], json!("1.2.1"));
        out.lock().unwrap().clear();
        app.handle_notification("winc/click", json!({
            "page": "overview", "id": "ov-tree-doing", "item": all_doing[0]["items"][1]["items"][0]["id"]
        }));
        let clicks = decode_frames(&out.lock().unwrap());
        assert_eq!(clicks[0]["method"], "winc/openFile");
        assert_eq!(clicks[0]["params"]["line"], 4);
        assert_eq!(clicks[0]["params"]["column"], 11);

        // All Critical tab: breadcrumb includes 一级todo / 1.2
        let all_crit = children[2]["items"].as_array().unwrap();
        assert_eq!(all_crit.len(), 1);
        assert!(
            all_crit[0]["detail"]
                .as_str()
                .unwrap()
                .contains("一级todo / 1.2")
        );
    }
}
