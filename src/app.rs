use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::actions::{TodoAction, apply_action};
use crate::config::Config;
use crate::decorations::{build_colors, build_decorations};
use crate::embedded::{
    EmbeddedFile, scan_text_for_embedded, scan_workspace_embedded, should_scan_code_file,
};
use crate::parser::{LineKind, ParsedDoc, TaskItem, TaskState};
use crate::projects::{ProjectInfo, ProjectTodoBundle, parse_projects_list, scan_projects_todos};
use crate::protocol::Host;
use crate::time_util::{compute_lasted, format_timestamp, now_local};
use crate::workspace::{
    DiskTodoFile, find_or_create_default_todo, is_todo_file, load_todo_file, relative_display,
    scan_todo_files,
};

const SIDEBAR_PAGE_ID: &str = "sidebar";
const OVERVIEW_PAGE_ID: &str = "overview";
const STATUS_ID: &str = "todo-timer";
const RPC_TIMEOUT: Duration = Duration::from_secs(5);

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
    remote: Option<String>,
    text: String,
    parsed: ParsedDoc,
}

#[derive(Debug, Clone)]
struct TodoSource {
    key: String,
    display: String,
    path: Option<String>,
    remote: Option<String>,
    is_active: bool,
    parsed: ParsedDoc,
}

#[derive(Debug, Clone)]
enum JumpAction {
    OpenFile {
        path: String,
        remote: Option<String>,
        line: usize,
        column: usize,
    },
    OpenFolder {
        path: String,
        remote: Option<String>,
    },
}

pub struct App {
    host: Host,
    config: Config,
    locale: String,
    workspace_root: Option<PathBuf>,
    extra_folders: Vec<PathBuf>,
    open_docs: HashMap<u64, TrackedDoc>,
    disk_todos: BTreeMap<String, DiskTodoFile>,
    embedded_files: Vec<EmbeddedFile>,
    projects_list: Vec<ProjectInfo>,
    projects_bundles: Vec<ProjectTodoBundle>,
    projects_loaded: bool,
    active_doc: Option<u64>,
    active_file_path: Option<String>,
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
}

impl App {
    pub fn new(host: Host) -> Self {
        let config = Config::default();
        let show_finished_in_files = config.files_show_finished;
        let overview_hide_empty = config.projects_hide_empty;
        let overview_hide_done = config.projects_hide_done;
        let overview_open_new_window = config.projects_open_new_window;
        Self {
            host,
            config,
            locale: "en-US".to_owned(),
            workspace_root: None,
            extra_folders: Vec::new(),
            open_docs: HashMap::new(),
            disk_todos: BTreeMap::new(),
            embedded_files: Vec::new(),
            projects_list: Vec::new(),
            projects_bundles: Vec::new(),
            projects_loaded: false,
            active_doc: None,
            active_file_path: None,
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
        let p = Path::new(path);
        self.workspace_roots()
            .iter()
            .any(|root| p.starts_with(root))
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

    pub fn on_tick(&mut self) {
        let has_doing = self
            .unified_todo_sources()
            .iter()
            .any(|s| !s.parsed.doing_tasks().is_empty())
            || self.projects_bundles.iter().any(|b| b.doing_count > 0);
        if !has_doing {
            return;
        }
        let doc_ids: Vec<u64> = self.open_docs.keys().copied().collect();
        for id in doc_ids {
            self.push_doc_decorations(id);
        }
        self.refresh_status_and_badge();
        if self.sidebar_open {
            self.render_sidebar();
        }
        if self.overview_open {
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
        if let Some(settings) = params.get("settings") {
            self.config.update_from_settings(settings);
            self.sync_toggles_from_config();
        }
        for file in self.disk_todos.values_mut() {
            file.parsed = ParsedDoc::parse(&file.text, &self.config);
        }
        if old_tags != self.config.embedded_tags || old_embedded != self.config.embedded_enabled {
            self.rescan_embedded();
        }
        if self.overview_open {
            self.rescan_projects_bundles();
        }
        self.reparse_open_docs();
    }

    fn on_workspace_changed(&mut self, params: &Value) {
        self.workspace_root = extract_local_path(params);
        self.start_file_watch();
        self.rescan_workspace();
        if self.overview_open {
            self.rescan_projects_bundles();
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
        self.rescan_workspace();
        self.refresh_status_and_badge();
        if self.sidebar_open {
            self.render_sidebar();
        }
    }

    fn on_projects_changed(&mut self, params: &Value) {
        self.projects_list = parse_projects_list(params);
        self.projects_loaded = true;
        if self.overview_open {
            self.rescan_projects_bundles();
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
        let mut live_overrides: HashMap<String, ParsedDoc> = HashMap::new();
        for doc in self.open_docs.values() {
            if let Some(p) = &doc.path {
                live_overrides.insert(p.clone(), doc.parsed.clone());
            }
        }
        self.projects_bundles =
            scan_projects_todos(&self.projects_list, &self.config, &live_overrides);
    }

    fn on_files_changed(&mut self, params: &Value) {
        let rescan = params
            .get("rescan")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if rescan {
            self.rescan_workspace();
        } else if let Some(files) = params.get("files").and_then(Value::as_array) {
            let roots = self.workspace_roots();
            for item in files {
                let Some(path) = extract_local_path(item) else {
                    continue;
                };
                if is_todo_file(&path) {
                    let key = path.to_string_lossy().into_owned();
                    if path.is_file() {
                        if let Some(loaded) = load_todo_file(&path, &roots, &self.config) {
                            self.disk_todos.insert(key, loaded);
                        }
                    } else {
                        self.disk_todos.remove(&key);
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
        if self.overview_open {
            self.rescan_projects_bundles();
            self.render_overview();
        }
    }

    fn on_document_saved(&mut self, params: &Value) {
        let Some(path) = extract_local_path(params) else {
            return;
        };
        let roots = self.workspace_roots();
        if is_todo_file(&path) {
            if let Some(loaded) = load_todo_file(&path, &roots, &self.config) {
                self.disk_todos.insert(loaded.path.clone(), loaded);
            }
            if self.overview_open {
                self.rescan_projects_bundles();
                self.render_overview();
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

    fn rescan_embedded(&mut self) {
        if !self.config.embedded_enabled {
            self.embedded_files.clear();
            return;
        }
        let roots = self.workspace_roots();
        self.embedded_files = scan_workspace_embedded(&roots, &self.config.embedded_tags);
    }

    fn rescan_single_embedded(&mut self, path: &Path) {
        let path_str = path.to_string_lossy().into_owned();
        self.embedded_files.retain(|f| f.path != path_str);

        if !path.is_file() || !should_scan_code_file(path) {
            return;
        }
        let Ok(bytes) = fs::read(path) else {
            return;
        };
        if bytes.len() > 512 * 1024 || bytes[..bytes.len().min(512)].contains(&0) {
            return;
        }
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return;
        };
        let roots = self.workspace_roots();
        let display = relative_display(path, &roots);
        if let Some(file) =
            scan_text_for_embedded(&path_str, &display, text, &self.config.embedded_tags)
        {
            self.embedded_files.push(file);
            self.embedded_files
                .sort_by(|a, b| a.display.cmp(&b.display));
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
        let path = params
            .get("path")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let remote = params
            .get("remote")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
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
        if self.overview_open {
            self.rescan_projects_bundles();
            self.render_overview();
        }
    }

    fn on_document_changed(&mut self, params: &Value) {
        let Some(id) = params.get("document").and_then(Value::as_u64) else {
            return;
        };
        let Some(doc) = self.open_docs.get_mut(&id) else {
            return;
        };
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
        if self.overview_open {
            self.rescan_projects_bundles();
            self.render_overview();
        }
    }

    fn on_document_closed(&mut self, params: &Value) {
        let Some(id) = params.get("document").and_then(Value::as_u64) else {
            return;
        };
        let closed_path = self.open_docs.remove(&id).and_then(|d| d.path);
        if let Some(path_str) = closed_path {
            let p = PathBuf::from(&path_str);
            let roots = self.workspace_roots();
            if p.is_file() {
                if let Some(loaded) = load_todo_file(&p, &roots, &self.config) {
                    self.disk_todos.insert(path_str, loaded);
                }
            } else {
                self.disk_todos.remove(&path_str);
            }
        }
        if self.active_doc == Some(id) {
            self.active_doc = self.open_docs.keys().next().copied();
        }
        self.refresh_status_and_badge();
        if self.sidebar_open {
            self.render_sidebar();
        }
        if self.overview_open {
            self.rescan_projects_bundles();
            self.render_overview();
        }
    }

    fn on_active_editor_changed(&mut self, params: &Value) {
        self.active_file_path = params
            .get("path")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);

        let doc_id = params.get("document").and_then(Value::as_u64);
        let mut needs_refresh = false;
        if let Some(id) = doc_id
            && self.open_docs.contains_key(&id)
        {
            self.active_doc = Some(id);
            needs_refresh = true;
        }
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
        match find_or_create_default_todo(&roots, &self.config, &existing) {
            Ok((path, created)) => {
                if created && let Some(loaded) = load_todo_file(&path, &roots, &self.config) {
                    self.disk_todos.insert(loaded.path.clone(), loaded);
                    if self.sidebar_open {
                        self.render_sidebar();
                    }
                }
                self.execute_jump(&JumpAction::OpenFile {
                    path: path.to_string_lossy().into_owned(),
                    remote: None,
                    line: 1,
                    column: 1,
                });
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

        let edits = apply_action(text, &line_ranges, action, &self.config, now_local());
        if edits.is_empty() {
            if action == TodoAction::Archive {
                self.host.notify(
                    "winc/notify",
                    json!({
                        "message": if self.is_zh() {
                            "没有可归档的已完成或已取消任务"
                        } else {
                            "No finished tasks to archive"
                        }
                    }),
                );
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
        let _ = self.host.request(
            "winc/applyEdit",
            json!({
                "document": document,
                "revision": revision,
                "edits": edit_values
            }),
            RPC_TIMEOUT,
        );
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
        let now_ts = format_timestamp(now_local());
        let zh = self.is_zh();
        let triggered_by_at = params
            .get("character")
            .and_then(Value::as_str)
            .is_some_and(|c| c == "@");

        let candidates: Vec<(&str, &str, String, bool)> = vec![
            (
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
                if zh { "高优先级" } else { "High priority" },
                "@high".to_owned(),
                false,
            ),
            (
                "@low",
                if zh { "低优先级" } else { "Low priority" },
                "@low".to_owned(),
                false,
            ),
            (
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
                if zh {
                    "预估工时 1 小时"
                } else {
                    "Estimate 1 hour"
                },
                "@est(${1:1h})".to_owned(),
                true,
            ),
        ];

        let items: Vec<Value> = candidates
            .into_iter()
            .enumerate()
            .map(|(idx, (label, detail, insert, snippet))| {
                let insert_text = if triggered_by_at {
                    insert.strip_prefix('@').unwrap_or(&insert).to_owned()
                } else {
                    insert
                };
                json!({
                    "label": label,
                    "kind": 14,
                    "detail": detail,
                    "sortText": format!("{idx:02}"),
                    "insertText": insert_text,
                    "snippet": snippet
                })
            })
            .collect();

        json!({ "items": items })
    }

    fn on_page_opened(&mut self, params: &Value) {
        match params.get("page").and_then(Value::as_str) {
            Some(SIDEBAR_PAGE_ID) => {
                self.sidebar_open = true;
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

        if page == SIDEBAR_PAGE_ID {
            match id {
                "todo-tabs" => {
                    if let Some(selected) = params.get("selected").and_then(Value::as_u64) {
                        self.sidebar_tab = selected as usize;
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
                    if let Some(selected) = params.get("selected").and_then(Value::as_u64) {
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
            if let Some(p) = &doc.path {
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
                remote: doc.remote.clone(),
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
                remote: None,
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
            let elapsed = first
                .started_raw()
                .and_then(|s| compute_lasted(s, now))
                .map(|d| format!(" · {d}"))
                .unwrap_or_default();
            let title_short = truncate_chars(&first.title, 28);
            let extra = if doing_count > 1 {
                format!(" (+{})", doing_count - 1)
            } else {
                String::new()
            };
            let status_text = format!("▶ {title_short}{elapsed}{extra}");
            let tooltip = if zh {
                format!(
                    "进行中：{} ({})\n点击跳转到任务行",
                    first.title, src.display
                )
            } else {
                format!(
                    "Doing: {} ({})\nClick to jump to task",
                    first.title, src.display
                )
            };
            self.status_target = src.path.clone().map(|path| JumpAction::OpenFile {
                path,
                remote: src.remote.clone(),
                line: first.line + 1,
                column: 1,
            });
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

            for t in src.parsed.doing_tasks() {
                if !matches_query(t, &query) {
                    continue;
                }
                let item_id = format!("doing-{}-{}", src.key, t.line + 1);
                if let Some(path) = &src.path {
                    self.sidebar_targets.insert(
                        item_id.clone(),
                        JumpAction::OpenFile {
                            path: path.clone(),
                            remote: src.remote.clone(),
                            line: t.line + 1,
                            column: 1,
                        },
                    );
                }
                let elapsed = t
                    .started_raw()
                    .and_then(|s| compute_lasted(s, now))
                    .unwrap_or_default();
                let context = if t.project_path.is_empty() {
                    src.display.clone()
                } else {
                    format!("{} · {}", t.project_path.join("/"), src.display)
                };
                let detail = if elapsed.is_empty() {
                    context
                } else {
                    format!("{elapsed} · {context}")
                };
                doing_items.push(json!({
                    "id": item_id,
                    "text": t.title,
                    "detail": detail,
                    "icon": "winc:run",
                    "tooltip": format!("{}:{}", src.display, t.line + 1)
                }));
            }

            for t in src.parsed.critical_tasks() {
                if !matches_query(t, &query) {
                    continue;
                }
                let item_id = format!("crit-{}-{}", src.key, t.line + 1);
                if let Some(path) = &src.path {
                    self.sidebar_targets.insert(
                        item_id.clone(),
                        JumpAction::OpenFile {
                            path: path.clone(),
                            remote: src.remote.clone(),
                            line: t.line + 1,
                            column: 1,
                        },
                    );
                }
                let detail = if t.project_path.is_empty() {
                    src.display.clone()
                } else {
                    format!("{} · {}", t.project_path.join("/"), src.display)
                };
                critical_items.push(json!({
                    "id": item_id,
                    "text": t.title,
                    "detail": detail,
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
        let embedded_snapshot = self.embedded_files.clone();
        for file in &embedded_snapshot {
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
                    self.sidebar_targets.insert(
                        item_id.clone(),
                        JumpAction::OpenFile {
                            path: item.path.clone(),
                            remote: None,
                            line: item.line,
                            column: item.column,
                        },
                    );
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
                self.sidebar_targets.insert(
                    file_id.clone(),
                    JumpAction::OpenFile {
                        path: file.path.clone(),
                        remote: None,
                        line: file.items.first().map_or(1, |i| i.line),
                        column: 1,
                    },
                );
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

        let doing_tab = if doing_items.is_empty() {
            json!({
                "type": "text",
                "muted": true,
                "text": if zh {
                    "暂无进行中的任务。在 .todo 文件中按 Alt+S 开始一项任务。"
                } else {
                    "No active tasks. Press Alt+S on a todo line to start one."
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
        let embedded_tab = json!({
            "type": "box",
            "direction": "column",
            "gap": 6,
            "children": [
                {
                    "type": "checkbox",
                    "id": "todo-embedded-active",
                    "label": if zh { "仅看当前文件" } else { "Active file only" },
                    "value": self.embedded_active_only
                },
                embedded_content
            ]
        });

        let titles = if zh {
            vec![
                format!("进行中 ({})", doing_items.len()),
                format!("高优 ({})", critical_items.len()),
                format!("文件 ({})", sources.len()),
                format!("代码 ({embedded_count})"),
            ]
        } else {
            vec![
                format!("Doing ({})", doing_items.len()),
                format!("Critical ({})", critical_items.len()),
                format!("Files ({})", sources.len()),
                format!("Code ({embedded_count})"),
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
        self.overview_targets.clear();

        let bundles = self.projects_bundles.clone();

        let mut total_projects = 0usize;
        let mut total_open = 0usize;
        let mut total_finished = 0usize;
        let mut all_projects_tree = Vec::new();
        let mut all_doing_items = Vec::new();
        let mut all_critical_items = Vec::new();

        for (p_idx, bundle) in bundles.iter().enumerate() {
            let project_in_ws = self.is_in_current_workspace(&bundle.project.path);
            let mut file_nodes = Vec::new();
            let mut project_visible_tasks = 0usize;

            for (f_idx, file) in bundle.files.iter().enumerate() {
                let mut task_nodes = Vec::new();
                for t in file.parsed.tasks() {
                    if t.in_archive {
                        continue;
                    }
                    if t.is_doing() && matches_overview_query(&bundle.project.name, t, &query) {
                        let item_id = format!("ov-doing-{p_idx}-{f_idx}-{}", t.line + 1);
                        self.overview_targets.insert(
                            item_id.clone(),
                            self.make_overview_jump(
                                project_in_ws,
                                &bundle.project.path,
                                &file.path,
                                t.line + 1,
                            ),
                        );
                        let elapsed = t
                            .started_raw()
                            .and_then(|s| compute_lasted(s, now))
                            .unwrap_or_default();
                        let detail = if elapsed.is_empty() {
                            format!("{} · {}", bundle.project.name, file.display)
                        } else {
                            format!("{elapsed} · {} · {}", bundle.project.name, file.display)
                        };
                        all_doing_items.push(json!({
                            "id": item_id,
                            "text": t.title,
                            "detail": detail,
                            "icon": "winc:run",
                            "tooltip": format!("{} → {}:{}", bundle.project.name, file.display, t.line + 1)
                        }));
                    }

                    if t.is_critical_unstarted()
                        && matches_overview_query(&bundle.project.name, t, &query)
                    {
                        let item_id = format!("ov-crit-{p_idx}-{f_idx}-{}", t.line + 1);
                        self.overview_targets.insert(
                            item_id.clone(),
                            self.make_overview_jump(
                                project_in_ws,
                                &bundle.project.path,
                                &file.path,
                                t.line + 1,
                            ),
                        );
                        all_critical_items.push(json!({
                            "id": item_id,
                            "text": t.title,
                            "detail": format!("{} · {}", bundle.project.name, file.display),
                            "icon": "winc:warning",
                            "tooltip": format!("{} → {}:{}", bundle.project.name, file.display, t.line + 1)
                        }));
                    }

                    if self.overview_hide_done && t.state != TaskState::Open {
                        continue;
                    }
                    if !matches_overview_query(&bundle.project.name, t, &query) {
                        continue;
                    }
                    project_visible_tasks += 1;
                    let item_id = format!("ov-task-{p_idx}-{f_idx}-{}", t.line + 1);
                    self.overview_targets.insert(
                        item_id.clone(),
                        self.make_overview_jump(
                            project_in_ws,
                            &bundle.project.path,
                            &file.path,
                            t.line + 1,
                        ),
                    );
                    let icon = match t.state {
                        TaskState::Done => "winc:check",
                        TaskState::Cancelled => "winc:stop",
                        TaskState::Open if t.is_doing() => "winc:run",
                        TaskState::Open if t.is_critical_unstarted() => "winc:warning",
                        TaskState::Open => "winc:task",
                    };
                    let section = if t.project_path.is_empty() {
                        format!(":{}", t.line + 1)
                    } else {
                        format!("{} :{}", t.project_path.join("/"), t.line + 1)
                    };
                    task_nodes.push(json!({
                        "id": item_id,
                        "text": t.title,
                        "detail": section,
                        "icon": icon
                    }));
                }

                if !task_nodes.is_empty() {
                    let file_id = format!("ov-file-{p_idx}-{f_idx}");
                    self.overview_targets.insert(
                        file_id.clone(),
                        self.make_overview_jump(project_in_ws, &bundle.project.path, &file.path, 1),
                    );
                    file_nodes.push(json!({
                        "id": file_id,
                        "text": file.display,
                        "icon": "winc:file",
                        "expanded": true,
                        "count": task_nodes.len(),
                        "items": task_nodes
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
            self.overview_targets.insert(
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
                format!("全部进行中 ({})", all_doing_items.len()),
                format!("全部高优 ({})", all_critical_items.len()),
            ]
        } else {
            vec![
                format!("Projects ({total_projects})"),
                format!("All Doing ({})", all_doing_items.len()),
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
                    "{total_projects} 个项目 · {total_finished}/{total_tasks} 已完成 ({pct}%) · {} 进行中 · {} 高优",
                    all_doing_items.len(),
                    all_critical_items.len()
                )
            } else {
                format!(
                    "{total_projects} projects · {total_finished}/{total_tasks} done ({pct}%) · {} doing · {} critical",
                    all_doing_items.len(),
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
    ) -> JumpAction {
        if in_current_workspace {
            JumpAction::OpenFile {
                path: file_path.to_owned(),
                remote: None,
                line,
                column: 1,
            }
        } else {
            JumpAction::OpenFolder {
                path: project_path.to_owned(),
                remote: None,
            }
        }
    }

    fn build_file_tree_node(&mut self, src: &TodoSource, query: &str) -> Option<Value> {
        let mut root_children: Vec<Value> = Vec::new();
        let mut current_project: Option<(String, String, String, Vec<Value>)> = None;

        let flush_project = |current: &mut Option<(String, String, String, Vec<Value>)>,
                             out: &mut Vec<Value>| {
            if let Some((proj_id, name, detail, tasks)) = current.take()
                && (!tasks.is_empty() || query.is_empty())
            {
                let mut node = serde_json::Map::new();
                node.insert("id".into(), json!(proj_id));
                node.insert("text".into(), json!(name));
                if !detail.is_empty() {
                    node.insert("detail".into(), json!(detail));
                }
                node.insert("icon".into(), json!("winc:list"));
                node.insert("expanded".into(), json!(true));
                if !tasks.is_empty() {
                    node.insert("count".into(), json!(tasks.len()));
                    node.insert("items".into(), json!(tasks));
                }
                out.push(Value::Object(node));
            }
        };

        for line in &src.parsed.lines {
            match &line.kind {
                LineKind::ArchiveHeader => {
                    flush_project(&mut current_project, &mut root_children);
                    if self.show_finished_in_files {
                        let proj_id = format!("arch-{}-{}", src.key, line.index + 1);
                        if let Some(path) = &src.path {
                            self.sidebar_targets.insert(
                                proj_id.clone(),
                                JumpAction::OpenFile {
                                    path: path.clone(),
                                    remote: src.remote.clone(),
                                    line: line.index + 1,
                                    column: 1,
                                },
                            );
                        }
                        current_project =
                            Some((proj_id, "Archive".to_owned(), String::new(), Vec::new()));
                    }
                }
                LineKind::Project {
                    name, in_archive, ..
                } => {
                    if *in_archive && !self.show_finished_in_files {
                        continue;
                    }
                    flush_project(&mut current_project, &mut root_children);
                    let proj_id = format!("proj-{}-{}", src.key, line.index + 1);
                    if let Some(path) = &src.path {
                        self.sidebar_targets.insert(
                            proj_id.clone(),
                            JumpAction::OpenFile {
                                path: path.clone(),
                                remote: src.remote.clone(),
                                line: line.index + 1,
                                column: 1,
                            },
                        );
                    }
                    let detail = src
                        .parsed
                        .project_stats_at(line.index)
                        .filter(|s| s.total() > 0)
                        .map(|s| format!("{}/{}", s.finished(), s.total()))
                        .unwrap_or_default();
                    current_project = Some((proj_id, name.clone(), detail, Vec::new()));
                }
                LineKind::Task(t) => {
                    if t.in_archive && !self.show_finished_in_files {
                        continue;
                    }
                    if t.state != TaskState::Open && !self.show_finished_in_files {
                        continue;
                    }
                    if !matches_query(t, query) {
                        continue;
                    }
                    let item_id = format!("ftask-{}-{}", src.key, t.line + 1);
                    if let Some(path) = &src.path {
                        self.sidebar_targets.insert(
                            item_id.clone(),
                            JumpAction::OpenFile {
                                path: path.clone(),
                                remote: src.remote.clone(),
                                line: t.line + 1,
                                column: 1,
                            },
                        );
                    }
                    let icon = match t.state {
                        TaskState::Done => "winc:check",
                        TaskState::Cancelled => "winc:stop",
                        TaskState::Open if t.is_doing() => "winc:run",
                        TaskState::Open if t.is_critical_unstarted() => "winc:warning",
                        TaskState::Open => "winc:task",
                    };
                    let task_node = json!({
                        "id": item_id,
                        "text": t.title,
                        "detail": format!(":{}", t.line + 1),
                        "icon": icon
                    });
                    if let Some((_, _, _, list)) = &mut current_project {
                        list.push(task_node);
                    } else {
                        root_children.push(task_node);
                    }
                }
                _ => {}
            }
        }
        flush_project(&mut current_project, &mut root_children);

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
                    remote: src.remote.clone(),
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

    fn execute_jump(&self, target: &JumpAction) {
        match target {
            JumpAction::OpenFile {
                path,
                remote,
                line,
                column,
            } => {
                let mut params = serde_json::Map::new();
                params.insert("path".into(), json!(path));
                if let Some(r) = remote {
                    params.insert("remote".into(), json!(r));
                }
                params.insert("line".into(), json!(line));
                params.insert("column".into(), json!(column));
                self.host.notify("winc/openFile", Value::Object(params));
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

fn extract_local_path(val: &Value) -> Option<PathBuf> {
    if val.get("remote").is_some_and(|r| !r.is_null()) {
        return None;
    }
    let path = val.get("path").and_then(Value::as_str)?;
    if path.is_empty() {
        None
    } else {
        Some(PathBuf::from(path))
    }
}

fn matches_query(task: &TaskItem, query_lower: &str) -> bool {
    if query_lower.is_empty() {
        return true;
    }
    if task.title.to_ascii_lowercase().contains(query_lower) {
        return true;
    }
    if task
        .project_path
        .iter()
        .any(|p| p.to_ascii_lowercase().contains(query_lower))
    {
        return true;
    }
    task.tags.iter().any(|t| {
        let full = format!("@{}", t.name.to_ascii_lowercase());
        full.contains(query_lower)
    })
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
}
