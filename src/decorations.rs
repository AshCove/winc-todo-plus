use chrono::NaiveDateTime;
use serde_json::{Value, json};

use crate::config::Config;
use crate::parser::{LineKind, ParsedDoc, TaskState};
use crate::time_util::format_duration_secs;

/// Builds the `winc/setDecorations` payload for a parsed `.todo` document.
pub fn build_decorations(
    document_id: u64,
    revision: u64,
    doc: &ParsedDoc,
    config: &Config,
    now: NaiveDateTime,
    zh: bool,
    jump_line: Option<usize>,
) -> Value {
    let mut items = Vec::new();

    for line in &doc.lines {
        let line_1based = line.index + 1;
        match &line.kind {
            LineKind::Project {
                in_archive: false, ..
            } if config.statistics_enabled => {
                if let Some(stats) = doc.project_stats_at(line.index)
                    && stats.total() > 0
                {
                    let mut text = format!(
                        "{}/{} ({}%)",
                        stats.finished(),
                        stats.total(),
                        stats.percentage()
                    );
                    if stats.remaining_est_secs > 0 {
                        text.push_str(&format!(
                            " · est {}",
                            format_duration_secs(stats.remaining_est_secs)
                        ));
                    }
                    let color = if stats.open == 0 { "added" } else { "muted" };
                    let tooltip = if zh {
                        format!(
                            "未完成 {} · 已完成 {} · 已取消 {}",
                            stats.open, stats.done, stats.cancelled
                        )
                    } else {
                        format!(
                            "Open: {} · Done: {} · Cancelled: {}",
                            stats.open, stats.done, stats.cancelled
                        )
                    };
                    items.push(json!({
                        "line": line_1based,
                        "text": text,
                        "color": color,
                        "tooltip": tooltip
                    }));
                }
            }
            LineKind::Task(task) if !task.in_archive => {
                let mut note = serde_json::Map::new();
                note.insert("line".into(), json!(line_1based));

                let mut has_content = false;
                let timing = task.elapsed(now);
                let subtask_summary = if config.statistics_enabled && task.has_subtasks() {
                    let stats = task.subtask_stats;
                    let mut text = format!(
                        "{}/{} ({}%)",
                        stats.finished(),
                        stats.total(),
                        stats.percentage()
                    );
                    if stats.remaining_est_secs > 0 {
                        text.push_str(&format!(
                            " · est {}",
                            format_duration_secs(stats.remaining_est_secs)
                        ));
                    }
                    if !task.in_doing_tree()
                        && timing.own.is_none()
                        && let Some(total) = timing.display()
                    {
                        text.push_str(&format!(" · {total}"));
                    }
                    Some(text)
                } else {
                    None
                };

                if task.in_doing_tree() {
                    let elapsed = timing.display().map_or_else(
                        || {
                            if zh {
                                "进行中".to_owned()
                            } else {
                                "doing".to_owned()
                            }
                        },
                        |d| format!("▶ {d}"),
                    );
                    let text = match &subtask_summary {
                        Some(sub) => format!("{elapsed} · {sub}"),
                        None => elapsed,
                    };
                    note.insert("text".into(), json!(text));
                    note.insert("color".into(), json!("warning"));
                    has_content = true;
                } else if task.is_critical_unstarted() {
                    let crit = if zh { "高优" } else { "critical" };
                    let text = match &subtask_summary {
                        Some(sub) => format!("{crit} · {sub}"),
                        None => crit.to_owned(),
                    };
                    note.insert("text".into(), json!(text));
                    note.insert("color".into(), json!("deleted"));
                    has_content = true;
                } else if let Some(sub) = &subtask_summary {
                    let (text, color) = match task.state {
                        TaskState::Open => {
                            let color = if task.subtask_stats.open == 0 {
                                "added"
                            } else {
                                "muted"
                            };
                            (sub.clone(), color)
                        }
                        TaskState::Done | TaskState::Cancelled if task.subtask_stats.open > 0 => {
                            let text = if zh {
                                format!("还有 {} 项未完成 · {sub}", task.subtask_stats.open)
                            } else {
                                format!("{} open subtask(s) · {sub}", task.subtask_stats.open)
                            };
                            (text, "warning")
                        }
                        TaskState::Done => (sub.clone(), "added"),
                        TaskState::Cancelled => (sub.clone(), "muted"),
                    };
                    note.insert("text".into(), json!(text));
                    note.insert("color".into(), json!(color));
                    has_content = true;
                }

                let subtask_tooltip = if task.has_subtasks() {
                    let stats = task.subtask_stats;
                    let mut tip = if zh {
                        format!(
                            "子任务：未完成 {} · 已完成 {} · 已取消 {}",
                            stats.open, stats.done, stats.cancelled
                        )
                    } else {
                        format!(
                            "Subtasks: Open {} · Done {} · Cancelled {}",
                            stats.open, stats.done, stats.cancelled
                        )
                    };
                    if let Some(hint) = timing.subtask_hint(zh) {
                        tip.push('\n');
                        tip.push_str(&hint);
                    }
                    Some(tip)
                } else {
                    None
                };

                if config.gutter_icons {
                    let (icon, gutter_color) = match task.state {
                        TaskState::Done => ("winc:check", "added"),
                        TaskState::Cancelled => ("winc:stop", "deleted"),
                        TaskState::Open if task.is_doing() => ("winc:run", "warning"),
                        TaskState::Open => ("winc:task", "muted"),
                    };
                    note.insert("id".into(), json!(format!("task-{line_1based}")));
                    note.insert("icon".into(), json!(icon));
                    if !note.contains_key("color") {
                        note.insert("color".into(), json!(gutter_color));
                    }
                    let click_hint = if zh {
                        "点击切换任务状态"
                    } else {
                        "Click to change task state"
                    };
                    let tooltip = match &subtask_tooltip {
                        Some(sub_tip) => format!("{sub_tip}\n{click_hint}"),
                        None => click_hint.to_owned(),
                    };
                    note.insert("tooltip".into(), json!(tooltip));
                    let (done_key, start_key, cancel_key) = if cfg!(target_os = "macos") {
                        ("⌃⌥D", "⌃⌥S", "⌃⌥C")
                    } else {
                        ("Alt+D", "Alt+S", "Alt+C")
                    };
                    let mut menu = vec![
                        json!({
                            "id": "toggle-done",
                            "title": if zh {
                                format!("标记完成 / 重新打开 ({done_key})")
                            } else {
                                format!("Toggle Done ({done_key})")
                            },
                            "icon": "winc:check"
                        }),
                        json!({
                            "id": "toggle-start",
                            "title": if zh {
                                format!("开始 / 取消开始 ({start_key})")
                            } else {
                                format!("Toggle Start ({start_key})")
                            },
                            "icon": "winc:run"
                        }),
                        json!({
                            "id": "toggle-cancelled",
                            "title": if zh {
                                format!("标记取消 ({cancel_key})")
                            } else {
                                format!("Toggle Cancelled ({cancel_key})")
                            },
                            "icon": "winc:stop"
                        }),
                    ];
                    if task.has_subtasks()
                        && (task.state == TaskState::Open || task.subtask_stats.open > 0)
                    {
                        menu.push(json!({
                            "id": "complete-subtree",
                            "title": if zh {
                                "完成整棵任务树（含子任务）"
                            } else {
                                "Complete with Subtasks"
                            },
                            "icon": "winc:checklist"
                        }));
                    }
                    menu.push(json!({
                        "id": "add-subtask",
                        "title": if zh { "添加子任务" } else { "Add Subtask" },
                        "icon": "winc:add"
                    }));
                    note.insert("menu".into(), json!(menu));
                    has_content = true;
                } else if let Some(sub_tip) = subtask_tooltip
                    && has_content
                {
                    note.insert("tooltip".into(), json!(sub_tip));
                }

                if jump_line == Some(line_1based) {
                    let label = note.get("text").and_then(Value::as_str).unwrap_or("");
                    let marked = format!("◀ {label}");
                    note.insert("text".into(), json!(marked.trim_end()));
                    note.insert("color".into(), json!("accent"));
                    has_content = true;
                }
                if has_content {
                    items.push(Value::Object(note));
                }
            }
            _ => {}
        }
    }

    json!({
        "document": document_id,
        "revision": revision,
        "items": items
    })
}

/// Builds the `winc/setColors` semantic color overlay for a parsed `.todo` document.
///
/// Only uses token names accepted by Winc's `lsp::token_kind()` so none are dropped,
/// complementing `syntax/todo.syntax` (which already provides `heading`, `inserted`,
/// `deleted`, and `warning` colors).
///
/// Token indices:
/// 0=comment, 1=keyword, 2=string, 3=macro, 4=number, 5=decorator, 6=operator
pub fn build_colors(document_id: u64, revision: u64, doc: &ParsedDoc) -> Value {
    const KINDS: &[&str] = &[
        "comment",
        "keyword",
        "string",
        "macro",
        "number",
        "decorator",
        "operator",
    ];
    let mut data: Vec<usize> = Vec::new();

    for line in &doc.lines {
        let line_1based = line.index + 1;
        let total_chars = line.raw.chars().count();
        if total_chars == 0 {
            continue;
        }

        match &line.kind {
            LineKind::Project {
                in_archive: true, ..
            } => {
                data.extend([line_1based, 1, total_chars, 0]);
            }
            LineKind::Task(task) => {
                let indent_chars = task.indent_str.chars().count();
                let sym_chars = task.symbol.chars().count();
                let sym_col = indent_chars + 1;
                let after_sym = sym_col + sym_chars;

                match task.state {
                    TaskState::Done | TaskState::Cancelled => {
                        // Dim task text while letting `.syntax` keep the leading symbol
                        // and trailing @done/@cancelled/@lasted tags accented.
                        let dim_end = task
                            .tags
                            .iter()
                            .find(|t| {
                                matches!(
                                    t.name.to_ascii_lowercase().as_str(),
                                    "done" | "cancelled" | "lasted"
                                )
                            })
                            .map_or(total_chars + 1, |t| t.start_char + 1);
                        if after_sym < dim_end {
                            data.extend([line_1based, after_sym, dim_end - after_sym, 0]);
                        }
                    }
                    TaskState::Open => {
                        // If a user configured a custom box symbol not in todo.syntax (e.g. `-`),
                        // ensure it still gets colored as an operator.
                        if task.symbol == "-" || task.symbol == ">" || task.symbol == "*" {
                            data.extend([line_1based, sym_col, sym_chars, 6]);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    json!({
        "document": document_id,
        "revision": revision,
        "kinds": KINDS,
        "data": data
    })
}
