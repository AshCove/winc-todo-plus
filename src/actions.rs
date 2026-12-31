use chrono::NaiveDateTime;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

use crate::config::Config;
use crate::parser::{
    LineKind, ParsedDoc, ParsedLine, TaskItem, TaskState, indent_columns_with_tab, parse_tags,
    split_indent, split_lines_lossless,
};
use crate::time_util::{compute_lasted, format_timestamp};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextEdit {
    /// 1-based line number.
    pub start_line: usize,
    /// 1-based char column.
    pub start_col: usize,
    /// 1-based line number.
    pub end_line: usize,
    /// 1-based char column.
    pub end_col: usize,
    pub text: String,
}

impl TextEdit {
    pub fn replace_line(line_0based: usize, old_line: &str, new_line: String) -> Self {
        let line_1based = line_0based + 1;
        let end_col = old_line.chars().count() + 1;
        Self {
            start_line: line_1based,
            start_col: 1,
            end_line: line_1based,
            end_col,
            text: new_line,
        }
    }

    pub fn replace_document(old_text: &str, new_text: String) -> Self {
        let lines = split_lines_lossless(old_text);
        let end_line = lines.len().max(1);
        let end_col = lines.last().map_or(1, |l| l.chars().count() + 1);
        Self {
            start_line: 1,
            start_col: 1,
            end_line,
            end_col,
            text: new_text,
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "start": { "line": self.start_line, "column": self.start_col },
            "end": { "line": self.end_line, "column": self.end_col },
            "text": self.text
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TodoAction {
    ToggleBox,
    ToggleStart,
    ToggleDone,
    ToggleCancelled,
    CompleteSubtree,
    AddSubtask,
    Archive,
    SortPriority,
}

impl TodoAction {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "toggle-box" => Some(Self::ToggleBox),
            "toggle-start" => Some(Self::ToggleStart),
            "toggle-done" => Some(Self::ToggleDone),
            "toggle-cancelled" => Some(Self::ToggleCancelled),
            "complete-subtree" => Some(Self::CompleteSubtree),
            "add-subtask" => Some(Self::AddSubtask),
            "archive" => Some(Self::Archive),
            "sort-priority" => Some(Self::SortPriority),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArchiveOutcome {
    pub edits: Vec<TextEdit>,
    pub skipped_with_open_subtasks: usize,
}

/// Computes edits for `action` on `text` for the given 1-based inclusive line ranges.
pub fn apply_action(
    text: &str,
    line_ranges: &[(usize, usize)],
    action: TodoAction,
    config: &Config,
    now: NaiveDateTime,
) -> Vec<TextEdit> {
    if action == TodoAction::Archive {
        return archive_finished_with_report(text, config).edits;
    }
    if action == TodoAction::SortPriority {
        return sort_tasks_by_priority(text, config);
    }

    let doc = ParsedDoc::parse(text, config);
    let mut target_lines = BTreeSet::new();
    for &(start, end) in line_ranges {
        let from = start.saturating_sub(1);
        let to = end.saturating_sub(1).min(doc.lines.len().saturating_sub(1));
        for line in from..=to {
            if line < doc.lines.len() {
                target_lines.insert(line);
            }
        }
    }

    if action == TodoAction::AddSubtask {
        return apply_add_subtask(text, &doc, &target_lines, config);
    }
    if matches!(
        action,
        TodoAction::ToggleDone | TodoAction::CompleteSubtree | TodoAction::ToggleCancelled
    ) {
        return apply_state_action(&doc, &target_lines, action, config, now);
    }

    let mut edits = Vec::new();
    for line_idx in target_lines {
        let parsed = &doc.lines[line_idx];
        let updated = match action {
            TodoAction::ToggleBox => transform_toggle_box(&doc, line_idx, config),
            TodoAction::ToggleStart => transform_toggle_start(parsed, config, now),
            TodoAction::ToggleDone
            | TodoAction::ToggleCancelled
            | TodoAction::CompleteSubtree
            | TodoAction::AddSubtask
            | TodoAction::Archive
            | TodoAction::SortPriority => unreachable!(),
        };
        if let Some(new_line) = updated
            && new_line != parsed.raw
        {
            edits.push(TextEdit::replace_line(line_idx, &parsed.raw, new_line));
        }
    }

    edits
}

fn apply_add_subtask(
    text: &str,
    doc: &ParsedDoc,
    target_lines: &BTreeSet<usize>,
    config: &Config,
) -> Vec<TextEdit> {
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let step = doc.detect_indent_step(&config.indentation);
    let mut edits = Vec::new();

    for &line_idx in target_lines {
        let parsed = &doc.lines[line_idx];
        match &parsed.kind {
            LineKind::Task(task) if !task.in_archive => {
                let child_indent = doc
                    .direct_subtasks(line_idx)
                    .first()
                    .map(|child| child.indent_str.clone())
                    .unwrap_or_else(|| format!("{}{step}", task.indent_str));
                let end_col = parsed.raw.chars().count() + 1;
                edits.push(TextEdit {
                    start_line: line_idx + 1,
                    start_col: end_col,
                    end_line: line_idx + 1,
                    end_col,
                    text: format!("{eol}{child_indent}{} ", config.box_symbol),
                });
            }
            LineKind::Project {
                in_archive: false, ..
            }
            | LineKind::Text {
                in_archive: false, ..
            } => {
                let (base_indent, _) = split_indent(&parsed.raw);
                let child_indent = format!("{base_indent}{step}");
                let end_col = parsed.raw.chars().count() + 1;
                edits.push(TextEdit {
                    start_line: line_idx + 1,
                    start_col: end_col,
                    end_line: line_idx + 1,
                    end_col,
                    text: format!("{eol}{child_indent}{} ", config.box_symbol),
                });
            }
            LineKind::Empty => {
                let indent = infer_indent_for_empty_line(doc, line_idx, config);
                let new_line = format!("{indent}{} ", config.box_symbol);
                if new_line != parsed.raw {
                    edits.push(TextEdit::replace_line(line_idx, &parsed.raw, new_line));
                }
            }
            _ => {}
        }
    }

    edits
}

fn apply_state_action(
    doc: &ParsedDoc,
    target_lines: &BTreeSet<usize>,
    action: TodoAction,
    config: &Config,
    now: NaiveDateTime,
) -> Vec<TextEdit> {
    let mut states: Vec<Option<TaskState>> = doc
        .lines
        .iter()
        .map(|line| match &line.kind {
            LineKind::Task(t) => Some(t.state),
            _ => None,
        })
        .collect();
    let mut pending_edits: BTreeMap<usize, String> = BTreeMap::new();
    let mut cascade_roots: Vec<usize> = Vec::new();
    let mut ancestor_candidates: BTreeSet<usize> = BTreeSet::new();
    let mut explicitly_reopened: BTreeSet<usize> = BTreeSet::new();

    // Pass 1: apply direct state transitions on selected lines.
    for &line_idx in target_lines {
        let parsed = &doc.lines[line_idx];
        match action {
            TodoAction::ToggleDone => {
                if let Some(new_line) = transform_toggle_done(parsed, config, now) {
                    if new_line != parsed.raw {
                        pending_edits.insert(line_idx, new_line);
                    }
                    if let LineKind::Task(task) = &parsed.kind {
                        if task.state == TaskState::Done {
                            states[line_idx] = Some(TaskState::Open);
                            explicitly_reopened.insert(line_idx);
                        } else {
                            states[line_idx] = Some(TaskState::Done);
                            if !task.in_archive {
                                if let Some(parent) = task.parent_line {
                                    ancestor_candidates.insert(parent);
                                }
                                if config.cascade_done {
                                    cascade_roots.push(line_idx);
                                }
                            }
                        }
                    }
                }
            }
            TodoAction::CompleteSubtree => match &parsed.kind {
                LineKind::Task(task) if !task.in_archive => {
                    if task.state != TaskState::Done {
                        if let Some(new_line) = mark_line_done(parsed, config, now)
                            && new_line != parsed.raw
                        {
                            pending_edits.insert(line_idx, new_line);
                        }
                        states[line_idx] = Some(TaskState::Done);
                        if let Some(parent) = task.parent_line {
                            ancestor_candidates.insert(parent);
                        }
                    }
                    cascade_roots.push(line_idx);
                }
                LineKind::Text {
                    in_archive: false, ..
                } => {
                    if let Some(new_line) = mark_line_done(parsed, config, now)
                        && new_line != parsed.raw
                    {
                        pending_edits.insert(line_idx, new_line);
                    }
                }
                _ => {}
            },
            TodoAction::ToggleCancelled => {
                if let Some(new_line) = transform_toggle_cancelled(parsed, config, now) {
                    if new_line != parsed.raw {
                        pending_edits.insert(line_idx, new_line);
                    }
                    if let LineKind::Task(task) = &parsed.kind {
                        if task.state == TaskState::Cancelled {
                            states[line_idx] = Some(TaskState::Open);
                            explicitly_reopened.insert(line_idx);
                        } else {
                            states[line_idx] = Some(TaskState::Cancelled);
                            if !task.in_archive
                                && let Some(parent) = task.parent_line
                            {
                                ancestor_candidates.insert(parent);
                            }
                        }
                    }
                }
            }
            _ => unreachable!(),
        }
    }

    // Pass 2: cascade Done downward to unfinished descendants.
    for root_line in cascade_roots {
        let mut cascaded_any = false;
        for desc_line in doc.descendant_task_lines(root_line) {
            if action == TodoAction::ToggleDone && target_lines.contains(&desc_line) {
                continue;
            }
            if states[desc_line] == Some(TaskState::Open) {
                let parsed = &doc.lines[desc_line];
                if let Some(new_line) = mark_line_done(parsed, config, now)
                    && new_line != parsed.raw
                {
                    pending_edits.insert(desc_line, new_line);
                }
                states[desc_line] = Some(TaskState::Done);
                cascaded_any = true;
            }
        }
        if cascaded_any && let Some(parent) = doc.task_at(root_line).and_then(|t| t.parent_line) {
            ancestor_candidates.insert(parent);
        }
    }

    // Pass 3: auto-complete Open ancestors bottom-up when all descendants are finished
    // and at least one descendant is Done.
    if config.auto_complete_parent {
        while let Some(ancestor_line) = ancestor_candidates.pop_last() {
            let Some(ancestor) = doc.task_at(ancestor_line) else {
                continue;
            };
            if ancestor.in_archive {
                continue;
            }
            if states[ancestor_line] != Some(TaskState::Open) {
                // Walk past already-finished intermediate parents so an open grandparent can complete.
                if let Some(parent) = ancestor.parent_line {
                    ancestor_candidates.insert(parent);
                }
                continue;
            }
            if explicitly_reopened.contains(&ancestor_line) {
                continue;
            }

            let descendants = doc.descendant_task_lines(ancestor_line);
            if descendants.is_empty() {
                continue;
            }
            let mut open_desc = 0usize;
            let mut done_desc = 0usize;
            for desc_line in descendants {
                match states[desc_line] {
                    Some(TaskState::Open) => open_desc += 1,
                    Some(TaskState::Done) => done_desc += 1,
                    _ => {}
                }
            }
            if open_desc == 0 && done_desc > 0 {
                let parsed = &doc.lines[ancestor_line];
                if let Some(new_line) = mark_line_done(parsed, config, now)
                    && new_line != parsed.raw
                {
                    pending_edits.insert(ancestor_line, new_line);
                }
                states[ancestor_line] = Some(TaskState::Done);
                if let Some(parent) = ancestor.parent_line {
                    ancestor_candidates.insert(parent);
                }
            }
        }
    }

    pending_edits
        .into_iter()
        .filter_map(|(line_idx, new_line)| {
            let raw = &doc.lines[line_idx].raw;
            if &new_line == raw {
                None
            } else {
                Some(TextEdit::replace_line(line_idx, raw, new_line))
            }
        })
        .collect()
}

/// Infers natural indentation for a new task on an empty line by looking at the nearest context above.
fn infer_indent_for_empty_line(doc: &ParsedDoc, line_idx: usize, config: &Config) -> String {
    let (existing_indent, _) = split_indent(&doc.lines[line_idx].raw);
    if !existing_indent.is_empty() {
        return existing_indent.to_owned();
    }
    let step = doc.detect_indent_step(&config.indentation);

    for prev in doc.lines[..line_idx].iter().rev() {
        match &prev.kind {
            LineKind::Empty => continue,
            LineKind::Task(task) => return task.indent_str.clone(),
            LineKind::Project { .. } | LineKind::ArchiveHeader => {
                let (proj_indent, _) = split_indent(&prev.raw);
                return format!("{proj_indent}{step}");
            }
            LineKind::Comment | LineKind::Text { .. } => {
                let (text_indent, _) = split_indent(&prev.raw);
                if !text_indent.is_empty() {
                    return text_indent.to_owned();
                }
            }
        }
    }

    step
}

fn transform_toggle_box(doc: &ParsedDoc, line_idx: usize, config: &Config) -> Option<String> {
    let parsed = &doc.lines[line_idx];
    match &parsed.kind {
        LineKind::Task(task) => match task.state {
            TaskState::Open => {
                let body = strip_prefix_symbol(&parsed.raw, task);
                Some(format!("{}{}", task.indent_str, body))
            }
            TaskState::Done | TaskState::Cancelled => {
                let body = strip_prefix_symbol(&parsed.raw, task);
                let body = remove_tags(&body, &["done", "cancelled", "lasted"]);
                Some(format!("{}{} {}", task.indent_str, config.box_symbol, body))
            }
        },
        LineKind::Comment | LineKind::ArchiveHeader | LineKind::Project { .. } => None,
        LineKind::Empty => {
            let indent = infer_indent_for_empty_line(doc, line_idx, config);
            Some(format!("{indent}{} ", config.box_symbol))
        }
        LineKind::Text { .. } => {
            let (indent, rest) = split_indent(&parsed.raw);
            Some(format!("{indent}{} {}", config.box_symbol, rest))
        }
    }
}

fn transform_toggle_start(
    parsed: &crate::parser::ParsedLine,
    config: &Config,
    now: NaiveDateTime,
) -> Option<String> {
    let started_tag = if config.timekeeping_enabled {
        format!("@started({})", format_timestamp(now))
    } else {
        "@started".to_owned()
    };

    match &parsed.kind {
        LineKind::Task(task) => {
            let body = strip_prefix_symbol(&parsed.raw, task);
            match task.state {
                TaskState::Open => {
                    if task.has_tag("started") {
                        let cleaned = remove_tags(&body, &["started"]);
                        Some(format!("{}{} {}", task.indent_str, task.symbol, cleaned))
                    } else {
                        let updated = append_tag(&body, &started_tag);
                        Some(format!("{}{} {}", task.indent_str, task.symbol, updated))
                    }
                }
                TaskState::Done | TaskState::Cancelled => {
                    let cleaned = remove_tags(&body, &["done", "cancelled", "lasted", "started"]);
                    let updated = append_tag(&cleaned, &started_tag);
                    Some(format!(
                        "{}{} {}",
                        task.indent_str, config.box_symbol, updated
                    ))
                }
            }
        }
        LineKind::Text { .. } => {
            let (indent, rest) = split_indent(&parsed.raw);
            let updated = append_tag(rest, &started_tag);
            Some(format!("{indent}{} {}", config.box_symbol, updated))
        }
        _ => None,
    }
}

fn mark_line_done(parsed: &ParsedLine, config: &Config, now: NaiveDateTime) -> Option<String> {
    match &parsed.kind {
        LineKind::Task(task) if task.state != TaskState::Done => {
            let body = strip_prefix_symbol(&parsed.raw, task);
            let started_raw = task.started_raw().map(ToOwned::to_owned);
            let mut updated = remove_tags(&body, &["done", "cancelled", "lasted", "doing"]);
            if config.timekeeping_enabled {
                updated = append_tag(&updated, &format!("@done({})", format_timestamp(now)));
                if let Some(started) = started_raw
                    && let Some(lasted) = compute_lasted(&started, now)
                {
                    updated = append_tag(&updated, &format!("@lasted({lasted})"));
                }
            }
            Some(format!(
                "{}{} {}",
                task.indent_str, config.done_symbol, updated
            ))
        }
        LineKind::Text { .. } => {
            let (indent, rest) = split_indent(&parsed.raw);
            let mut updated = rest.trim_end().to_owned();
            if config.timekeeping_enabled {
                updated = append_tag(&updated, &format!("@done({})", format_timestamp(now)));
            }
            Some(format!("{indent}{} {}", config.done_symbol, updated))
        }
        _ => None,
    }
}

fn transform_toggle_done(
    parsed: &ParsedLine,
    config: &Config,
    now: NaiveDateTime,
) -> Option<String> {
    match &parsed.kind {
        LineKind::Task(task) if task.state == TaskState::Done => {
            let body = strip_prefix_symbol(&parsed.raw, task);
            let cleaned = remove_tags(&body, &["done", "lasted"]);
            Some(format!(
                "{}{} {}",
                task.indent_str, config.box_symbol, cleaned
            ))
        }
        _ => mark_line_done(parsed, config, now),
    }
}

fn transform_toggle_cancelled(
    parsed: &crate::parser::ParsedLine,
    config: &Config,
    now: NaiveDateTime,
) -> Option<String> {
    match &parsed.kind {
        LineKind::Task(task) => {
            let body = strip_prefix_symbol(&parsed.raw, task);
            if task.state == TaskState::Cancelled {
                let cleaned = remove_tags(&body, &["cancelled", "lasted"]);
                Some(format!(
                    "{}{} {}",
                    task.indent_str, config.box_symbol, cleaned
                ))
            } else {
                let started_raw = task.started_raw().map(ToOwned::to_owned);
                let mut updated = remove_tags(&body, &["done", "cancelled", "lasted", "doing"]);
                if config.timekeeping_enabled {
                    updated =
                        append_tag(&updated, &format!("@cancelled({})", format_timestamp(now)));
                    if let Some(started) = started_raw
                        && let Some(lasted) = compute_lasted(&started, now)
                    {
                        updated = append_tag(&updated, &format!("@lasted({lasted})"));
                    }
                }
                Some(format!(
                    "{}{} {}",
                    task.indent_str, config.cancelled_symbol, updated
                ))
            }
        }
        LineKind::Text { .. } => {
            let (indent, rest) = split_indent(&parsed.raw);
            let mut updated = rest.trim_end().to_owned();
            if config.timekeeping_enabled {
                updated = append_tag(&updated, &format!("@cancelled({})", format_timestamp(now)));
            }
            Some(format!("{indent}{} {}", config.cancelled_symbol, updated))
        }
        _ => None,
    }
}

fn task_priority_rank(task: &TaskItem) -> u8 {
    match task.state {
        TaskState::Open => {
            if task.is_doing() {
                0
            } else if task.has_tag("critical") {
                1
            } else if task.has_tag("high") || task.has_tag("today") {
                2
            } else if task.has_tag("low") {
                4
            } else {
                3
            }
        }
        TaskState::Done => 5,
        TaskState::Cancelled => 6,
    }
}

/// Stably and recursively sorts contiguous sibling task blocks at every nesting depth
/// by priority & status, while leaving `Archive:` untouched.
fn sort_tasks_by_priority(text: &str, config: &Config) -> Vec<TextEdit> {
    let doc = ParsedDoc::parse(text, config);
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let tab_width = config.tab_width();
    let end_limit = doc.archive_line.unwrap_or(doc.lines.len());

    let mut out_lines = sort_task_slice(&doc.lines[..end_limit], tab_width);
    for line in &doc.lines[end_limit..] {
        out_lines.push(line.raw.clone());
    }

    let mut new_text = out_lines.join(eol);
    if text.ends_with('\n') && !new_text.ends_with('\n') {
        new_text.push_str(eol);
    }

    if new_text == text {
        Vec::new()
    } else {
        vec![TextEdit::replace_document(text, new_text)]
    }
}

fn sort_task_slice(lines: &[ParsedLine], tab_width: usize) -> Vec<String> {
    let mut out = Vec::with_capacity(lines.len());
    let mut i = 0;

    while i < lines.len() {
        if let LineKind::Task(first_task) = &lines[i].kind {
            let group_indent = first_task.indent_width;
            let mut blocks: Vec<(u8, Vec<String>)> = Vec::new();

            while i < lines.len() {
                let LineKind::Task(task) = &lines[i].kind else {
                    break;
                };
                if task.indent_width != group_indent {
                    break;
                }
                let rank = task_priority_rank(task);
                let mut j = i + 1;
                while j < lines.len() {
                    match &lines[j].kind {
                        LineKind::Empty | LineKind::ArchiveHeader => break,
                        _ => {
                            let (child_indent_str, _) = split_indent(&lines[j].raw);
                            if indent_columns_with_tab(child_indent_str, tab_width) > group_indent {
                                j += 1;
                            } else {
                                break;
                            }
                        }
                    }
                }
                let mut block = Vec::with_capacity(j - i);
                block.push(lines[i].raw.clone());
                if j > i + 1 {
                    block.extend(sort_task_slice(&lines[i + 1..j], tab_width));
                }
                blocks.push((rank, block));
                i = j;
            }

            blocks.sort_by_key(|(rank, _)| *rank);
            for (_, block) in blocks {
                out.extend(block);
            }
            continue;
        }

        out.push(lines[i].raw.clone());
        i += 1;
    }

    out
}

pub fn archive_finished_with_report(text: &str, config: &Config) -> ArchiveOutcome {
    let doc = ParsedDoc::parse(text, config);
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let tab_width = config.tab_width();

    let mut skip = vec![false; doc.lines.len()];
    let mut archived_entries: Vec<String> = Vec::new();
    let mut skipped_with_open_subtasks = 0usize;

    let mut i = 0;
    while i < doc.lines.len() {
        if let LineKind::Task(task) = &doc.lines[i].kind
            && !task.in_archive
            && matches!(task.state, TaskState::Done | TaskState::Cancelled)
        {
            let root_indent = task.indent_width;

            // 1. Find the contiguous indented block that would move with this task.
            let mut block_end = i + 1;
            while block_end < doc.lines.len() {
                match &doc.lines[block_end].kind {
                    LineKind::Empty | LineKind::ArchiveHeader => break,
                    _ => {
                        let (child_indent_str, _) = split_indent(&doc.lines[block_end].raw);
                        if indent_columns_with_tab(child_indent_str, tab_width) > root_indent {
                            block_end += 1;
                        } else {
                            break;
                        }
                    }
                }
            }

            // 2. Check for any unfinished descendant subtask, including across blank lines,
            // so archiving never hides or orphans unfinished subtasks.
            let mut has_open_subtask = false;
            let mut scan = i + 1;
            while scan < doc.lines.len() {
                match &doc.lines[scan].kind {
                    LineKind::ArchiveHeader => break,
                    LineKind::Empty => {
                        scan += 1;
                    }
                    kind => {
                        let (child_indent_str, _) = split_indent(&doc.lines[scan].raw);
                        if indent_columns_with_tab(child_indent_str, tab_width) > root_indent {
                            if let LineKind::Task(child) = kind
                                && child.state == TaskState::Open
                            {
                                has_open_subtask = true;
                                break;
                            }
                            scan += 1;
                        } else {
                            break;
                        }
                    }
                }
            }

            if has_open_subtask {
                skipped_with_open_subtasks += 1;
                i += 1;
                continue;
            }

            skip[i] = true;

            let mut root_line = format!("{}{}", config.indentation, doc.lines[i].raw.trim_start());
            if !task.project_path.is_empty() && !task.has_tag("project") {
                let project_tag = format!("@project({})", task.project_path.join("."));
                root_line = append_tag(&root_line, &project_tag);
            }
            archived_entries.push(root_line);

            for (j, child_line) in doc.lines.iter().enumerate().take(block_end).skip(i + 1) {
                let (child_indent_str, child_rest) = split_indent(&child_line.raw);
                let child_indent = indent_columns_with_tab(child_indent_str, tab_width);
                skip[j] = true;
                let extra_spaces = child_indent.saturating_sub(root_indent);
                archived_entries.push(format!(
                    "{}{}{}",
                    config.indentation,
                    " ".repeat(extra_spaces),
                    child_rest
                ));
            }
            i = block_end;
            continue;
        }
        i += 1;
    }

    if archived_entries.is_empty() {
        return ArchiveOutcome {
            edits: Vec::new(),
            skipped_with_open_subtasks,
        };
    }

    let mut out_lines: Vec<String> =
        Vec::with_capacity(doc.lines.len() + archived_entries.len() + 2);
    let mut inserted = false;

    for (idx, line) in doc.lines.iter().enumerate() {
        if skip[idx] {
            continue;
        }
        out_lines.push(line.raw.clone());
        if doc.archive_line == Some(idx) {
            for entry in &archived_entries {
                out_lines.push(entry.clone());
            }
            inserted = true;
        }
    }

    if !inserted {
        while out_lines.last().is_some_and(|l| l.trim().is_empty()) {
            out_lines.pop();
        }
        if !out_lines.is_empty() {
            out_lines.push(String::new());
        }
        out_lines.push("Archive:".to_owned());
        for entry in archived_entries {
            out_lines.push(entry);
        }
    }

    let mut new_text = out_lines.join(eol);
    if text.ends_with('\n') && !new_text.ends_with('\n') {
        new_text.push_str(eol);
    }

    let edits = if new_text == text {
        Vec::new()
    } else {
        vec![TextEdit::replace_document(text, new_text)]
    };
    ArchiveOutcome {
        edits,
        skipped_with_open_subtasks,
    }
}

fn strip_prefix_symbol(raw: &str, task: &TaskItem) -> String {
    let rest = &raw[task.indent_str.len()..];
    let after = rest.strip_prefix(&task.symbol).unwrap_or(rest);
    after
        .strip_prefix(' ')
        .or_else(|| after.strip_prefix('\t'))
        .unwrap_or(after)
        .trim_end()
        .to_owned()
}

fn append_tag(body: &str, tag: &str) -> String {
    let trimmed = body.trim_end();
    if trimmed.is_empty() {
        tag.to_owned()
    } else {
        format!("{trimmed} {tag}")
    }
}

fn remove_tags(body: &str, names: &[&str]) -> String {
    let tags = parse_tags(body);
    let to_remove: Vec<(usize, usize)> = tags
        .into_iter()
        .filter(|t| names.iter().any(|n| t.name.eq_ignore_ascii_case(n)))
        .map(|t| (t.start_char, t.end_char))
        .collect();
    if to_remove.is_empty() {
        return body.trim_end().to_owned();
    }

    let chars: Vec<char> = body.chars().collect();
    let mut out = String::with_capacity(body.len());
    let mut cursor = 0;

    for (start, end) in to_remove {
        let cut_start = if start > cursor && chars[start - 1] == ' ' {
            start - 1
        } else {
            start
        };
        if cut_start > cursor {
            out.extend(&chars[cursor..cut_start]);
        }
        cursor = end;
    }
    if cursor < chars.len() {
        out.extend(&chars[cursor..]);
    }
    out.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time_util::parse_timestamp;

    fn apply_edits_in_memory(text: &str, edits: &[TextEdit]) -> String {
        let mut lines: Vec<String> = split_lines_lossless(text)
            .into_iter()
            .map(ToOwned::to_owned)
            .collect();
        if edits.len() == 1
            && edits[0].start_line == 1
            && edits[0].end_line == lines.len()
            && edits[0].start_col == 1
        {
            return edits[0].text.clone();
        }
        for edit in edits.iter().rev() {
            assert_eq!(edit.start_line, edit.end_line);
            let idx = edit.start_line - 1;
            let chars: Vec<char> = lines[idx].chars().collect();
            let before: String = chars[..edit.start_col - 1].iter().collect();
            let after: String = chars[edit.end_col - 1..].iter().collect();
            lines[idx] = format!("{before}{}{after}", edit.text);
        }
        lines.join("\n")
    }

    #[test]
    fn alt_s_starts_and_alt_d_computes_lasted() {
        let cfg = Config::default();
        let t1 = parse_timestamp("26-12-30 15:00:48").unwrap();
        let t2 = parse_timestamp("26-12-30 15:01:07").unwrap();

        let src = "Work:\n  ☐ Implement Alt+S @critical";
        let edits1 = apply_action(src, &[(2, 2)], TodoAction::ToggleStart, &cfg, t1);
        let started = apply_edits_in_memory(src, &edits1);
        assert_eq!(
            started,
            "Work:\n  ☐ Implement Alt+S @critical @started(26-12-30 15:00:48)"
        );

        let edits2 = apply_action(&started, &[(2, 2)], TodoAction::ToggleDone, &cfg, t2);
        let done = apply_edits_in_memory(&started, &edits2);
        assert_eq!(
            done,
            "Work:\n  ✔ Implement Alt+S @critical @started(26-12-30 15:00:48) @done(26-12-30 15:01:07) @lasted(19s)"
        );

        let edits3 = apply_action(&done, &[(2, 2)], TodoAction::ToggleDone, &cfg, t2);
        let reopened = apply_edits_in_memory(&done, &edits3);
        assert_eq!(
            reopened,
            "Work:\n  ☐ Implement Alt+S @critical @started(26-12-30 15:00:48)"
        );
    }

    #[test]
    fn toggle_start_only_changes_selected_task_and_never_accumulates_time() {
        let cfg = Config::default();
        let now = parse_timestamp("26-12-31 14:15:48").unwrap();
        let src = "☐ 迁移 @doing @started(26-12-31 14:12)\n    ☐ 设备 @started(26-12-31 14:13)";
        let cancelled = apply_action(src, &[(1, 1)], TodoAction::ToggleStart, &cfg, now);
        assert_eq!(cancelled.len(), 1);
        let idle = apply_edits_in_memory(src, &cancelled);
        assert_eq!(idle, "☐ 迁移 @doing\n    ☐ 设备 @started(26-12-31 14:13)");

        let restarted = apply_action(&idle, &[(1, 1)], TodoAction::ToggleStart, &cfg, now);
        let running = apply_edits_in_memory(&idle, &restarted);
        assert_eq!(
            running,
            "☐ 迁移 @doing @started(26-12-31 14:15:48)\n    ☐ 设备 @started(26-12-31 14:13)"
        );
        let reset = apply_action(&running, &[(1, 1)], TodoAction::ToggleStart, &cfg, now);
        assert_eq!(apply_edits_in_memory(&running, &reset), idle);
    }

    #[test]
    fn toggle_start_without_timekeeping_only_toggles_tag() {
        let cfg = Config {
            timekeeping_enabled: false,
            ..Config::default()
        };
        let now = parse_timestamp("26-12-31 14:15:48").unwrap();
        let src = "☐ 项目";
        let start = apply_action(src, &[(1, 1)], TodoAction::ToggleStart, &cfg, now);
        let running = apply_edits_in_memory(src, &start);
        assert_eq!(running, "☐ 项目 @started");
        let reset = apply_action(&running, &[(1, 1)], TodoAction::ToggleStart, &cfg, now);
        assert_eq!(apply_edits_in_memory(&running, &reset), src);
    }

    #[test]
    fn archive_moves_done_and_cancelled_with_project_tag() {
        let cfg = Config::default();
        let t = parse_timestamp("26-12-30 16:00").unwrap();
        let src = "Backend:\n  ☐ Open item\n  ✔ Shipped API @done(26-12-30 15:00)\n  ✘ Cancelled task @cancelled(26-12-30 15:10)\n";
        let edits = apply_action(src, &[(1, 1)], TodoAction::Archive, &cfg, t);
        let archived = apply_edits_in_memory(src, &edits);
        assert_eq!(
            archived,
            "Backend:\n  ☐ Open item\n\nArchive:\n  ✔ Shipped API @done(26-12-30 15:00) @project(Backend)\n  ✘ Cancelled task @cancelled(26-12-30 15:10) @project(Backend)\n"
        );
    }

    #[test]
    fn archive_keeps_finished_parent_when_unfinished_subtask_exists() {
        let cfg = Config::default();
        let src = "\
Backend:
  ✔ Release v1 @done(26-12-30 15:00)
    ☐ Write migration guide @critical
    ✔ Update changelog @done(26-12-30 14:50)
  ✔ Purely done task @done(26-12-30 14:00)
    note attached
    ✔ Finished subtask @done(26-12-30 13:50)
";
        let report = archive_finished_with_report(src, &cfg);
        assert_eq!(report.skipped_with_open_subtasks, 1);
        let archived = apply_edits_in_memory(src, &report.edits);
        let expected = "\
Backend:
  ✔ Release v1 @done(26-12-30 15:00)
    ☐ Write migration guide @critical

Archive:
  ✔ Update changelog @done(26-12-30 14:50) @project(Backend)
  ✔ Purely done task @done(26-12-30 14:00) @project(Backend)
    note attached
    ✔ Finished subtask @done(26-12-30 13:50)
";
        assert_eq!(archived, expected);
    }

    #[test]
    fn archive_keeps_nested_ancestors_of_unfinished_grandchild() {
        let cfg = Config::default();
        let src = "\
Sprint:
  ✔ Epic @done(26-12-30 15:00)
    ✔ Story @done(26-12-30 14:50)
      ☐ Remaining subtask @started(26-12-30 14:55)
";
        let report = archive_finished_with_report(src, &cfg);
        assert!(report.edits.is_empty());
        assert_eq!(report.skipped_with_open_subtasks, 2);
    }

    #[test]
    fn archive_keeps_parent_when_unfinished_subtask_follows_blank_line_or_cancelled_parent() {
        let cfg = Config::default();
        let src = "\
Backend:
  ✔ Release @done(26-12-30 15:00)

    ☐ Write migration guide @critical
  ✘ Cancelled epic @cancelled(26-12-30 15:05)
    ☐ Still open follow-up
";
        let report = archive_finished_with_report(src, &cfg);
        assert!(report.edits.is_empty());
        assert_eq!(report.skipped_with_open_subtasks, 2);
    }

    #[test]
    fn toggle_box_on_empty_line_inherits_nested_indent() {
        let cfg = Config::default();
        let t = parse_timestamp("26-12-30 16:00").unwrap();
        let src = "Parent:\n  Child:\n";
        let edits = apply_action(src, &[(3, 3)], TodoAction::ToggleBox, &cfg, t);
        let updated = apply_edits_in_memory(src, &edits);
        assert_eq!(updated, "Parent:\n  Child:\n    ☐ ");
    }

    #[test]
    fn sort_priority_orders_tasks_preserving_children_and_archive() {
        let cfg = Config::default();
        let t = parse_timestamp("26-12-30 16:00").unwrap();
        let src = "\
Sprint:
  ✔ Done task @done(26-12-30 14:00)
  ☐ Low item @low
  ☐ Critical bug @critical
    note attached to critical
  ☐ Active work @started(26-12-30 15:00)
  ☐ High priority @high

Archive:
  ✔ Keep untouched @done(26-12-29 10:00)
";
        let edits = apply_action(src, &[(1, 1)], TodoAction::SortPriority, &cfg, t);
        let sorted = apply_edits_in_memory(src, &edits);
        let expected = "\
Sprint:
  ☐ Active work @started(26-12-30 15:00)
  ☐ Critical bug @critical
    note attached to critical
  ☐ High priority @high
  ☐ Low item @low
  ✔ Done task @done(26-12-30 14:00)

Archive:
  ✔ Keep untouched @done(26-12-29 10:00)
";
        assert_eq!(sorted, expected);
    }

    #[test]
    fn toggle_done_cascades_to_open_subtasks_by_default_and_respects_toggle() {
        let mut cfg = Config::default();
        assert!(cfg.cascade_done);
        assert!(cfg.auto_complete_parent);
        let t = parse_timestamp("26-12-31 11:00").unwrap();
        let src = "\
☐ 一级todo @started(26-12-31 10:46)
    ☐ 1.1
    ✔ 1.2 @done(26-12-31 10:50)
    ✘ 1.3 @cancelled(26-12-31 10:51)
    ☐ 1.4
        ☐ 1.4.1 @started(26-12-31 10:55)";

        // Default cascade_done = true: marks parent + all Open descendants Done, preserves already Done/Cancelled.
        let edits = apply_action(src, &[(1, 1)], TodoAction::ToggleDone, &cfg, t);
        let done = apply_edits_in_memory(src, &edits);
        assert_eq!(
            done,
            "\
✔ 一级todo @started(26-12-31 10:46) @done(26-12-31 11:00:00) @lasted(14m)
    ✔ 1.1 @done(26-12-31 11:00:00)
    ✔ 1.2 @done(26-12-31 10:50)
    ✘ 1.3 @cancelled(26-12-31 10:51)
    ✔ 1.4 @done(26-12-31 11:00:00)
        ✔ 1.4.1 @started(26-12-31 10:55) @done(26-12-31 11:00:00) @lasted(5m)"
        );

        // Reopening a Done parent only reopens the parent line.
        let reopen_edits = apply_action(&done, &[(1, 1)], TodoAction::ToggleDone, &cfg, t);
        let reopened = apply_edits_in_memory(&done, &reopen_edits);
        assert!(reopened.starts_with("☐ 一级todo @started(26-12-31 10:46)\n    ✔ 1.1"));

        // With cascade_done = false: ToggleDone only marks the parent line, while CompleteSubtree still cascades.
        cfg.cascade_done = false;
        let single_edits = apply_action(src, &[(1, 1)], TodoAction::ToggleDone, &cfg, t);
        let single = apply_edits_in_memory(src, &single_edits);
        assert!(single.starts_with(
            "✔ 一级todo @started(26-12-31 10:46) @done(26-12-31 11:00:00) @lasted(14m)\n    ☐ 1.1"
        ));

        let subtree_edits = apply_action(src, &[(1, 1)], TodoAction::CompleteSubtree, &cfg, t);
        assert_eq!(apply_edits_in_memory(src, &subtree_edits), done);
    }

    #[test]
    fn auto_complete_parent_bubbles_up_multi_level_and_skips_all_cancelled() {
        let mut cfg = Config::default();
        let t = parse_timestamp("26-12-31 11:00").unwrap();
        let src = "\
☐ 一级todo @started(26-12-31 10:46)
    ✔ 1.1 @done(26-12-31 10:48)
    ☐ 1.2
        ✔ 1.2.1 @done(26-12-31 10:50)
        ☐ 1.2.2";

        // Completing the final leaf `1.2.2` auto-completes `1.2` AND `一级todo` with @lasted!
        let edits = apply_action(src, &[(5, 5)], TodoAction::ToggleDone, &cfg, t);
        let done = apply_edits_in_memory(src, &edits);
        assert_eq!(
            done,
            "\
✔ 一级todo @started(26-12-31 10:46) @done(26-12-31 11:00:00) @lasted(14m)
    ✔ 1.1 @done(26-12-31 10:48)
    ✔ 1.2 @done(26-12-31 11:00:00)
        ✔ 1.2.1 @done(26-12-31 10:50)
        ✔ 1.2.2 @done(26-12-31 11:00:00)"
        );

        // Cancelling the final leaf when another sibling is Done also completes the parent chain.
        let cancel_edits = apply_action(src, &[(5, 5)], TodoAction::ToggleCancelled, &cfg, t);
        let cancel_done = apply_edits_in_memory(src, &cancel_edits);
        assert!(cancel_done.starts_with(
            "✔ 一级todo @started(26-12-31 10:46) @done(26-12-31 11:00:00) @lasted(14m)"
        ));
        assert!(cancel_done.contains("    ✔ 1.2 @done(26-12-31 11:00:00)"));
        assert!(cancel_done.contains("        ✘ 1.2.2 @cancelled(26-12-31 11:00:00)"));

        // If ALL subtasks are cancelled (0 Done), parent must remain Open.
        let all_cancel_src = "☐ Parent\n    ✘ Child 1 @cancelled(26-12-31 10:50)\n    ☐ Child 2";
        let ac_edits = apply_action(
            all_cancel_src,
            &[(3, 3)],
            TodoAction::ToggleCancelled,
            &cfg,
            t,
        );
        let ac_res = apply_edits_in_memory(all_cancel_src, &ac_edits);
        assert!(ac_res.starts_with("☐ Parent\n"));

        // Walks through an already-Done intermediate parent to complete an Open grandparent.
        let mid_done_src = "☐ Grand\n    ✔ Mid @done(26-12-31 10:50)\n        ☐ Leaf";
        let mid_edits = apply_action(mid_done_src, &[(3, 3)], TodoAction::ToggleDone, &cfg, t);
        let mid_res = apply_edits_in_memory(mid_done_src, &mid_edits);
        assert!(mid_res.starts_with("✔ Grand @done(26-12-31 11:00:00)\n"));

        // With auto_complete_parent = false, parent stays Open.
        cfg.auto_complete_parent = false;
        let no_auto = apply_action(src, &[(5, 5)], TodoAction::ToggleDone, &cfg, t);
        let res_no_auto = apply_edits_in_memory(src, &no_auto);
        assert!(res_no_auto.starts_with("☐ 一级todo @started(26-12-31 10:46)\n"));
        assert!(res_no_auto.contains("    ☐ 1.2\n"));
        assert!(res_no_auto.contains("        ✔ 1.2.2 @done(26-12-31 11:00:00)"));
    }

    #[test]
    fn add_subtask_detects_four_space_indent_and_preserves_existing_child_indent() {
        let cfg = Config::default(); // default is 2 spaces
        let t = parse_timestamp("26-12-31 11:00").unwrap();
        let src = "☐ 一级todo\n    ☐ 1.1\n    ☐ 1.2";

        // On `1.2` (line 3), should detect 4-space step and insert 8-space child line.
        let edits = apply_action(src, &[(3, 3)], TodoAction::AddSubtask, &cfg, t);
        let updated = apply_edits_in_memory(src, &edits);
        assert_eq!(updated, "☐ 一级todo\n    ☐ 1.1\n    ☐ 1.2\n        ☐ ");
    }

    #[test]
    fn sort_priority_recursively_sorts_nested_subtasks() {
        let cfg = Config::default();
        let t = parse_timestamp("26-12-31 11:00").unwrap();
        let src = "\
☐ 2# @low
    ✔ 2.0 @done(26-12-31 10:40)
    ☐ 2.1 @low
    ☐ 2.2 @critical
        ☐ 2.2.1 @low
        ☐ 2.2.2 @critical
☐ 1# @started(26-12-31 10:46)
";
        let edits = apply_action(src, &[(1, 1)], TodoAction::SortPriority, &cfg, t);
        let sorted = apply_edits_in_memory(src, &edits);
        let expected = "\
☐ 1# @started(26-12-31 10:46)
☐ 2# @low
    ☐ 2.2 @critical
        ☐ 2.2.2 @critical
        ☐ 2.2.1 @low
    ☐ 2.1 @low
    ✔ 2.0 @done(26-12-31 10:40)
";
        assert_eq!(sorted, expected);
    }
}
