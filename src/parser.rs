use std::collections::HashSet;

use chrono::NaiveDateTime;

use crate::config::Config;
use crate::time_util::{format_duration_secs, parse_duration_secs, parse_timestamp};

pub const KNOWN_BOX_SYMBOLS: &[&str] = &[
    "☐", "□", "❑", "❍", "■", "⬜", "▪", "▫", "–", "—", "≡", "→", "›", "[ ]", "[]", "-",
];
pub const KNOWN_DONE_SYMBOLS: &[&str] = &["✔", "✓", "☑", "[x]", "[X]", "[+]", "+"];
pub const KNOWN_CANCELLED_SYMBOLS: &[&str] = &["✘", "[-]", "x", "X"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
    Open,
    Done,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    pub name: String,
    pub value: Option<String>,
    /// 0-based char offset of `@` on the line.
    pub start_char: usize,
    /// 0-based exclusive char offset after the tag (including `(...)` if present).
    pub end_char: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SubtaskStats {
    pub open: usize,
    pub done: usize,
    pub cancelled: usize,
    pub remaining_est_secs: i64,
}

impl SubtaskStats {
    pub fn total(&self) -> usize {
        self.open + self.done + self.cancelled
    }

    pub fn finished(&self) -> usize {
        self.done + self.cancelled
    }

    pub fn percentage(&self) -> u32 {
        let total = self.total();
        if total == 0 {
            0
        } else {
            ((self.finished() * 100) as f64 / total as f64).round() as u32
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskItem {
    pub line: usize,
    pub indent_str: String,
    pub indent_width: usize,
    pub state: TaskState,
    pub symbol: String,
    pub title: String,
    pub tags: Vec<Tag>,
    pub in_archive: bool,
    pub project_path: Box<[String]>,
    pub parent_line: Option<usize>,
    pub parent_tasks: Vec<String>,
    pub subtask_stats: SubtaskStats,
    pub has_doing_descendant: bool,
    // Sorted once when parsing. An open interval ends at the current render time.
    subtask_times: Vec<TimeSpan>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TimeSpan {
    start: NaiveDateTime,
    end: Option<NaiveDateTime>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskElapsed {
    pub own: Option<i64>,
    pub subtasks: Option<i64>,
}

impl TaskElapsed {
    pub fn display(self) -> Option<String> {
        self.own.or(self.subtasks).map(format_duration_secs)
    }

    pub fn subtask_hint(self, zh: bool) -> Option<String> {
        let total = format_duration_secs(self.subtasks?);
        Some(if zh {
            format!("子任务去重耗时 {total}")
        } else {
            format!("Subtasks (overlaps counted once) {total}")
        })
    }
}

impl TaskItem {
    pub fn tag(&self, name: &str) -> Option<&Tag> {
        self.tags.iter().find(|t| t.name.eq_ignore_ascii_case(name))
    }

    pub fn has_tag(&self, name: &str) -> bool {
        self.tag(name).is_some()
    }

    pub fn has_subtasks(&self) -> bool {
        self.subtask_stats.total() > 0
    }

    /// Returns combined breadcrumb path: `project_path` followed by `parent_tasks`.
    pub fn full_context_path(&self) -> Vec<&str> {
        self.project_path
            .iter()
            .chain(self.parent_tasks.iter())
            .map(String::as_str)
            .collect()
    }

    pub fn started_raw(&self) -> Option<&str> {
        self.tag("started").and_then(|t| t.value.as_deref())
    }

    fn time_span(&self) -> Option<TimeSpan> {
        let start = parse_timestamp(self.started_raw()?)?;
        let end_tag = match self.state {
            TaskState::Open => return Some(TimeSpan { start, end: None }),
            TaskState::Done => "done",
            TaskState::Cancelled => "cancelled",
        };
        let end = parse_timestamp(self.tag(end_tag)?.value.as_deref()?)?;
        (end >= start).then_some(TimeSpan {
            start,
            end: Some(end),
        })
    }

    pub fn elapsed(&self, now: NaiveDateTime) -> TaskElapsed {
        let own = self
            .time_span()
            .map(|span| (span.end.unwrap_or(now) - span.start).num_seconds().max(0));
        // Charge only the part of each interval not covered by an earlier one.
        // Each descendant contributes its own timestamps, never its rollup or @lasted.
        let mut covered_until = NaiveDateTime::MIN;
        let mut total = 0;
        for span in &self.subtask_times {
            let end = span.end.unwrap_or(now);
            let start = span.start.max(covered_until);
            if end > start {
                total += (end - start).num_seconds();
                covered_until = end;
            }
        }
        TaskElapsed {
            own,
            subtasks: (!self.subtask_times.is_empty()).then_some(total),
        }
    }

    /// Context parents belong in the tree, but don't inflate the active task count.
    pub fn in_doing_tree(&self) -> bool {
        self.is_doing() || (self.state == TaskState::Open && self.has_doing_descendant)
    }

    pub fn is_doing(&self) -> bool {
        !self.in_archive
            && self.state == TaskState::Open
            && (self.has_tag("doing") || self.has_tag("started"))
    }

    pub fn is_critical_unstarted(&self) -> bool {
        !self.in_archive
            && self.state == TaskState::Open
            && self.has_tag("critical")
            && !self.has_tag("started")
            && !self.has_tag("doing")
    }

    pub fn estimate_secs(&self) -> Option<i64> {
        if let Some(val) = self.tag("est").and_then(|t| t.value.as_deref()) {
            return parse_duration_secs(val);
        }
        // Todo+ shorthand: `@2h30m`
        for tag in &self.tags {
            if tag.value.is_none()
                && tag.name.chars().next().is_some_and(|c| c.is_ascii_digit())
                && let Some(secs) = parse_duration_secs(&tag.name)
            {
                return Some(secs);
            }
        }
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineKind {
    Empty,
    Comment,
    ArchiveHeader,
    Project {
        name: String,
        indent_width: usize,
        in_archive: bool,
    },
    Task(TaskItem),
    Text {
        indent_width: usize,
        in_archive: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedLine {
    pub index: usize,
    pub raw: String,
    pub kind: LineKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectStats {
    pub line: usize,
    pub name: String,
    pub path: Vec<String>,
    pub open: usize,
    pub done: usize,
    pub cancelled: usize,
    pub remaining_est_secs: i64,
}

impl ProjectStats {
    pub fn total(&self) -> usize {
        self.open + self.done + self.cancelled
    }

    pub fn finished(&self) -> usize {
        self.done + self.cancelled
    }

    pub fn percentage(&self) -> u32 {
        let total = self.total();
        if total == 0 {
            0
        } else {
            ((self.finished() * 100) as f64 / total as f64).round() as u32
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ParsedDoc {
    pub lines: Vec<ParsedLine>,
    pub projects: Vec<ProjectStats>,
    pub archive_line: Option<usize>,
}

impl ParsedDoc {
    pub fn parse(text: &str, config: &Config) -> Self {
        let raw_lines: Vec<&str> = split_lines_lossless(text);
        let tab_width = config.tab_width();
        let mut parsed_lines: Vec<ParsedLine> = Vec::with_capacity(raw_lines.len());
        let mut projects: Vec<ProjectStats> = Vec::new();
        // Stack of (indent_width, project_index_in_projects)
        let mut project_stack: Vec<(usize, usize)> = Vec::new();
        // Stack of (indent_width, line_index_in_parsed_lines) for nested tasks
        let mut task_stack: Vec<(usize, usize)> = Vec::new();
        let mut archive_line: Option<usize> = None;

        for (index, raw) in raw_lines.iter().enumerate() {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                parsed_lines.push(ParsedLine {
                    index,
                    raw: (*raw).to_owned(),
                    kind: LineKind::Empty,
                });
                continue;
            }

            let (indent_str, rest) = split_indent(raw);
            let indent_width = indent_columns_with_tab(indent_str, tab_width);

            if rest.starts_with("//") {
                parsed_lines.push(ParsedLine {
                    index,
                    raw: (*raw).to_owned(),
                    kind: LineKind::Comment,
                });
                continue;
            }

            if is_archive_header(rest) && archive_line.is_none() {
                archive_line = Some(index);
                project_stack.clear();
                task_stack.clear();
                parsed_lines.push(ParsedLine {
                    index,
                    raw: (*raw).to_owned(),
                    kind: LineKind::ArchiveHeader,
                });
                continue;
            }

            let in_archive = archive_line.is_some();

            if let Some((state, symbol, after_sym)) = match_task_prefix(rest, config) {
                while project_stack
                    .last()
                    .is_some_and(|(p_indent, _)| indent_width <= *p_indent)
                {
                    project_stack.pop();
                }
                while task_stack
                    .last()
                    .is_some_and(|(t_indent, _)| indent_width <= *t_indent)
                {
                    task_stack.pop();
                }

                let project_path = project_stack
                    .iter()
                    .map(|(_, idx)| projects[*idx].name.clone())
                    .collect();
                let parent_line = task_stack.last().map(|&(_, line_idx)| line_idx);
                let parent_tasks: Vec<String> = task_stack
                    .iter()
                    .filter_map(|&(_, line_idx)| match &parsed_lines[line_idx].kind {
                        LineKind::Task(parent) => Some(parent.title.clone()),
                        _ => None,
                    })
                    .collect();

                let tags = parse_tags(raw);
                let title = strip_tags_from_title(after_sym);

                let task = TaskItem {
                    line: index,
                    indent_str: indent_str.to_owned(),
                    indent_width,
                    state,
                    symbol: symbol.to_owned(),
                    title,
                    tags,
                    in_archive,
                    project_path,
                    parent_line,
                    parent_tasks,
                    subtask_stats: SubtaskStats::default(),
                    has_doing_descendant: false,
                    subtask_times: Vec::new(),
                };

                if !in_archive {
                    let est = if task.state == TaskState::Open {
                        task.estimate_secs().unwrap_or(0)
                    } else {
                        0
                    };
                    for (_, proj_idx) in &project_stack {
                        let p = &mut projects[*proj_idx];
                        match task.state {
                            TaskState::Open => {
                                p.open += 1;
                                p.remaining_est_secs += est;
                            }
                            TaskState::Done => p.done += 1,
                            TaskState::Cancelled => p.cancelled += 1,
                        }
                    }
                    let span = if task_stack.is_empty() {
                        None
                    } else {
                        task.time_span()
                    };
                    let doing = task.is_doing();
                    for &(_, ancestor_line) in &task_stack {
                        if let LineKind::Task(ancestor) = &mut parsed_lines[ancestor_line].kind {
                            ancestor.has_doing_descendant |= doing;
                            if let Some(span) = span {
                                ancestor.subtask_times.push(span);
                            }
                            match task.state {
                                TaskState::Open => {
                                    ancestor.subtask_stats.open += 1;
                                    ancestor.subtask_stats.remaining_est_secs += est;
                                }
                                TaskState::Done => ancestor.subtask_stats.done += 1,
                                TaskState::Cancelled => ancestor.subtask_stats.cancelled += 1,
                            }
                        }
                    }
                }

                parsed_lines.push(ParsedLine {
                    index,
                    raw: (*raw).to_owned(),
                    kind: LineKind::Task(task),
                });
                task_stack.push((indent_width, index));
                continue;
            }

            if let Some(name) = match_project_header(rest) {
                while task_stack
                    .last()
                    .is_some_and(|(t_indent, _)| indent_width <= *t_indent)
                {
                    task_stack.pop();
                }
                if !in_archive {
                    while project_stack
                        .last()
                        .is_some_and(|(p_indent, _)| indent_width <= *p_indent)
                    {
                        project_stack.pop();
                    }
                    let mut path: Vec<String> = project_stack
                        .iter()
                        .map(|(_, idx)| projects[*idx].name.clone())
                        .collect();
                    path.push(name.clone());
                    let proj_idx = projects.len();
                    projects.push(ProjectStats {
                        line: index,
                        name: name.clone(),
                        path,
                        open: 0,
                        done: 0,
                        cancelled: 0,
                        remaining_est_secs: 0,
                    });
                    project_stack.push((indent_width, proj_idx));
                }

                parsed_lines.push(ParsedLine {
                    index,
                    raw: (*raw).to_owned(),
                    kind: LineKind::Project {
                        name,
                        indent_width,
                        in_archive,
                    },
                });
                continue;
            }

            while task_stack
                .last()
                .is_some_and(|(t_indent, _)| indent_width <= *t_indent)
            {
                task_stack.pop();
            }

            parsed_lines.push(ParsedLine {
                index,
                raw: (*raw).to_owned(),
                kind: LineKind::Text {
                    indent_width,
                    in_archive,
                },
            });
        }

        for line in &mut parsed_lines {
            if let LineKind::Task(t) = &mut line.kind {
                t.subtask_times.sort_unstable_by_key(|span| span.start);
            }
        }
        Self {
            lines: parsed_lines,
            projects,
            archive_line,
        }
    }

    pub fn tasks(&self) -> impl Iterator<Item = &TaskItem> {
        self.lines.iter().filter_map(|l| match &l.kind {
            LineKind::Task(t) => Some(t),
            _ => None,
        })
    }

    pub fn task_at(&self, line: usize) -> Option<&TaskItem> {
        match &self.lines.get(line)?.kind {
            LineKind::Task(t) => Some(t),
            _ => None,
        }
    }

    /// Winc uses one-based character columns. Tabs count as one character.
    pub fn task_column(&self, line_1based: usize) -> usize {
        let Some(line) = line_1based.checked_sub(1).and_then(|i| self.lines.get(i)) else {
            return 1;
        };
        let LineKind::Task(task) = &line.kind else {
            return 1;
        };
        let prefix = task.indent_str.len() + task.symbol.chars().count();
        let mut skip_to = prefix;
        let mut tags = task.tags.iter().peekable();
        for (index, ch) in line.raw.chars().enumerate().skip(prefix) {
            if index < skip_to || ch.is_whitespace() {
                continue;
            }
            if let Some(tag) = tags.next_if(|tag| tag.start_char == index) {
                skip_to = tag.end_char;
            } else {
                return index + 1;
            }
        }
        line.raw.chars().count() + 1
    }

    /// Returns all direct child subtasks whose `parent_line == Some(parent_line)`.
    pub fn direct_subtasks(&self, parent_line: usize) -> Vec<&TaskItem> {
        self.tasks()
            .filter(|t| !t.in_archive && t.parent_line == Some(parent_line))
            .collect()
    }

    /// Returns all descendant task line indices under `parent_line` in document order.
    pub fn descendant_task_lines(&self, parent_line: usize) -> Vec<usize> {
        let mut result = Vec::new();
        let mut ancestors = HashSet::new();
        ancestors.insert(parent_line);
        for task in self.tasks() {
            if task.in_archive || task.line <= parent_line {
                continue;
            }
            if let Some(p) = task.parent_line
                && ancestors.contains(&p)
            {
                result.push(task.line);
                ancestors.insert(task.line);
            }
        }
        result
    }

    /// Returns true if a parent already represents this branch in the Doing tree.
    pub fn has_doing_ancestor(&self, line: usize) -> bool {
        let mut cur = self.task_at(line).and_then(|t| t.parent_line);
        while let Some(parent_idx) = cur {
            if let Some(parent) = self.task_at(parent_idx) {
                if parent.in_doing_tree() {
                    return true;
                }
                cur = parent.parent_line;
            } else {
                break;
            }
        }
        false
    }

    /// Detects the file's dominant indentation step from actual parent/child task or project pairs,
    /// falling back to `fallback` (from user config) when none is observed yet.
    pub fn detect_indent_step(&self, fallback: &str) -> String {
        // 1. Prefer observed parent-task -> child-task indent delta.
        for task in self.tasks() {
            if task.in_archive {
                continue;
            }
            if let Some(parent_idx) = task.parent_line
                && let Some(parent) = self.task_at(parent_idx)
                && let Some(delta) = task.indent_str.strip_prefix(&parent.indent_str)
                && !delta.is_empty()
            {
                return delta.to_owned();
            }
        }
        // 2. Fall back to observed project -> direct child (project or task) delta.
        let mut project_indents: Vec<(usize, &str)> = Vec::new();
        for line in &self.lines {
            match &line.kind {
                LineKind::ArchiveHeader => break,
                LineKind::Project {
                    indent_width,
                    in_archive: false,
                    ..
                } => {
                    let (indent_str, _) = split_indent(&line.raw);
                    while project_indents
                        .last()
                        .is_some_and(|(w, _)| *w >= *indent_width)
                    {
                        project_indents.pop();
                    }
                    if let Some((_, parent_indent)) = project_indents.last()
                        && let Some(delta) = indent_str.strip_prefix(parent_indent)
                        && !delta.is_empty()
                    {
                        return delta.to_owned();
                    }
                    project_indents.push((*indent_width, indent_str));
                }
                LineKind::Task(task) if !task.in_archive => {
                    while project_indents
                        .last()
                        .is_some_and(|(w, _)| *w >= task.indent_width)
                    {
                        project_indents.pop();
                    }
                    if let Some((_, parent_indent)) = project_indents.last()
                        && let Some(delta) = task.indent_str.strip_prefix(parent_indent)
                        && !delta.is_empty()
                    {
                        return delta.to_owned();
                    }
                    if !task.indent_str.is_empty() {
                        return task.indent_str.clone();
                    }
                }
                _ => {}
            }
        }
        fallback.to_owned()
    }

    pub fn doing_tasks(&self) -> Vec<&TaskItem> {
        self.tasks().filter(|t| t.is_doing()).collect()
    }

    pub fn critical_tasks(&self) -> Vec<&TaskItem> {
        self.tasks().filter(|t| t.is_critical_unstarted()).collect()
    }

    pub fn project_stats_at(&self, line: usize) -> Option<&ProjectStats> {
        self.projects.iter().find(|p| p.line == line)
    }
}

pub fn split_lines_lossless(text: &str) -> Vec<&str> {
    if text.is_empty() {
        return vec![""];
    }
    text.split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect()
}

pub fn split_indent(line: &str) -> (&str, &str) {
    let idx = line
        .char_indices()
        .find(|(_, c)| *c != ' ' && *c != '\t')
        .map_or(line.len(), |(i, _)| i);
    (&line[..idx], &line[idx..])
}

pub fn indent_columns_with_tab(indent: &str, tab_width: usize) -> usize {
    indent
        .chars()
        .map(|c| if c == '\t' { tab_width } else { 1 })
        .sum()
}

fn is_archive_header(rest: &str) -> bool {
    let trimmed = rest.trim_end();
    trimmed.eq_ignore_ascii_case("Archive:")
}

fn match_project_header(rest: &str) -> Option<String> {
    // Strip trailing tags like `Project: @today`
    let before_tags = strip_trailing_tags(rest).trim_end();
    let name = before_tags.strip_suffix(':')?.trim();
    if name.is_empty() || name.contains("://") {
        return None;
    }
    Some(name.to_owned())
}

fn strip_trailing_tags(s: &str) -> &str {
    let mut end = s.len();
    loop {
        let trimmed = s[..end].trim_end();
        if trimmed.is_empty() {
            return trimmed;
        }
        // Check if it ends with `@tag` or `@tag(...)`
        if let Some(at) = find_trailing_tag_start(trimmed) {
            end = at;
        } else {
            return trimmed;
        }
    }
}

fn find_trailing_tag_start(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = bytes.len();
    if i == 0 {
        return None;
    }
    if bytes[i - 1] == b')' {
        let open = s.rfind('(')?;
        i = open;
    }
    let name_end = i;
    while i > 0 && is_tag_name_byte(bytes[i - 1]) {
        i -= 1;
    }
    if i == name_end || i == 0 || bytes[i - 1] != b'@' {
        return None;
    }
    let at = i - 1;
    if at == 0 || bytes[at - 1].is_ascii_whitespace() {
        Some(at)
    } else {
        None
    }
}

fn match_task_prefix<'a>(rest: &'a str, config: &Config) -> Option<(TaskState, &'a str, &'a str)> {
    // Configured symbols take precedence.
    for (state, sym) in [
        (TaskState::Done, config.done_symbol.as_str()),
        (TaskState::Cancelled, config.cancelled_symbol.as_str()),
        (TaskState::Open, config.box_symbol.as_str()),
    ] {
        if let Some(after) = match_symbol_token(rest, sym) {
            return Some((state, &rest[..sym.len()], after));
        }
    }

    for &sym in KNOWN_DONE_SYMBOLS {
        if let Some(after) = match_symbol_token(rest, sym) {
            return Some((TaskState::Done, &rest[..sym.len()], after));
        }
    }
    for &sym in KNOWN_CANCELLED_SYMBOLS {
        if let Some(after) = match_symbol_token(rest, sym) {
            return Some((TaskState::Cancelled, &rest[..sym.len()], after));
        }
    }
    for &sym in KNOWN_BOX_SYMBOLS {
        if let Some(after) = match_symbol_token(rest, sym) {
            return Some((TaskState::Open, &rest[..sym.len()], after));
        }
    }
    None
}

fn match_symbol_token<'a>(rest: &'a str, sym: &str) -> Option<&'a str> {
    let after = rest.strip_prefix(sym)?;
    if after.is_empty() {
        return Some("");
    }
    if let Some(stripped) = after.strip_prefix(' ') {
        return Some(stripped);
    }
    if let Some(stripped) = after.strip_prefix('\t') {
        return Some(stripped);
    }
    None
}

fn is_tag_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.'
}

/// Parses `@tag` and `@tag(value)` occurrences on a line, returning 0-based char indices.
pub fn parse_tags(line: &str) -> Vec<Tag> {
    let chars: Vec<(usize, char)> = line.char_indices().collect();
    let mut tags = Vec::new();
    let mut i = 0;

    while i < chars.len() {
        let (byte_pos, ch) = chars[i];
        if ch == '@' && (i == 0 || chars[i - 1].1.is_whitespace()) {
            let start_char = i;
            let name_start_byte = byte_pos + 1;
            let mut j = i + 1;
            while j < chars.len() && chars[j].1.is_ascii() && is_tag_name_byte(chars[j].1 as u8) {
                j += 1;
            }
            if j > i + 1 {
                let name_end_byte = if j < chars.len() {
                    chars[j].0
                } else {
                    line.len()
                };
                let name = line[name_start_byte..name_end_byte].to_owned();
                let mut end_char = j;
                let mut value = None;

                if j < chars.len() && chars[j].1 == '(' {
                    let val_start_byte = chars[j].0 + 1;
                    let mut k = j + 1;
                    while k < chars.len() && chars[k].1 != ')' {
                        k += 1;
                    }
                    if k < chars.len() && chars[k].1 == ')' {
                        let val_end_byte = chars[k].0;
                        value = Some(line[val_start_byte..val_end_byte].to_owned());
                        end_char = k + 1;
                    }
                }

                tags.push(Tag {
                    name,
                    value,
                    start_char,
                    end_char,
                });
                i = end_char;
                continue;
            }
        }
        i += 1;
    }

    tags
}

fn strip_tags_from_title(after_sym: &str) -> String {
    let tags = parse_tags(after_sym);
    if tags.is_empty() {
        return after_sym.trim().to_owned();
    }
    let chars: Vec<char> = after_sym.chars().collect();
    let mut out = String::with_capacity(after_sym.len());
    let mut cursor = 0;
    for tag in tags {
        if tag.start_char > cursor {
            out.extend(&chars[cursor..tag.start_char]);
        }
        cursor = tag.end_char;
    }
    if cursor < chars.len() {
        out.extend(&chars[cursor..]);
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parallel_and_nested_tasks_count_overlapping_time_once() {
        let doc = ParsedDoc::parse(
            "☐ 云平台数据迁移 @doing
    ☐ 设备迁移 @started(26-12-31 14:12)
    ☐ 同名项目 @started(26-12-31 14:12)
    ☐ 产线 @started(26-12-31 10:44)
    ☐ 绑定设备 @started(26-12-31 14:13)
    ☐ 创建人 @started(26-12-31 11:45)
    ☐ 用户迁移 @started(26-12-31 14:13)
    ☐ 公司迁移 @started(26-12-31 14:13)
☐ #1 @started(26-12-31 14:14)
    ☐ 大是大非 @started(26-12-31 14:15)
        ☐ 都发的 @started(26-12-31 14:15)",
            &Config::default(),
        );
        let now = parse_timestamp("26-12-31 14:20:00").unwrap();
        let migration = doc.task_at(0).unwrap().elapsed(now);
        assert_eq!(migration.own, None);
        assert_eq!(migration.display().as_deref(), Some("3h36m"));
        let later = parse_timestamp("26-12-31 14:30:00").unwrap();
        let root = doc.task_at(8).unwrap().elapsed(later);
        assert_eq!(root.display().as_deref(), Some("16m"));
        assert_eq!(root.subtasks, Some(15 * 60));
        assert_eq!(
            doc.task_at(9).unwrap().elapsed(later).subtasks,
            Some(15 * 60)
        );
    }

    #[test]
    fn subtask_time_excludes_gaps_and_incomplete_or_reversed_records() {
        let doc = ParsedDoc::parse(
            "☐ Parent
  ☐ Branch
    ☐ Live @started(26-12-31 14:00:05)
    ✔ B @started(26-12-31 10:20) @done(26-12-31 11:00)
  ✔ A @started(26-12-31 10:00) @done(26-12-31 10:30) @lasted(4h)
  ✘ C @started(26-12-31 10:15) @cancelled(26-12-31 10:20)
  ✔ D @started(26-12-31 08:00)
  ✔ E @started(26-12-31 08:00) @done(26-12-31 07:00)
  ☐ Manually active @doing
  ☐ Missing @started(invalid)
Archive:
  ☐ Archived @started(26-12-30 08:00)",
            &Config::default(),
        );
        let now = parse_timestamp("26-12-31 14:30:10").unwrap();
        let parent = doc.task_at(0).unwrap();
        assert!(!parent.is_doing());
        assert!(parent.in_doing_tree());
        assert_eq!(parent.elapsed(now).subtasks, Some(5405));
        assert_eq!(doc.task_at(1).unwrap().elapsed(now).subtasks, Some(4205));
        assert_eq!(doc.task_at(5).unwrap().elapsed(now).own, Some(300));
        assert_eq!(doc.task_at(8).unwrap().elapsed(now).display(), None);
        assert_eq!(doc.task_at(9).unwrap().elapsed(now).display(), None);
    }

    #[test]
    fn parses_projects_tasks_tags_and_stats() {
        let src = "\
Project A:
  ☐ Build parser @critical @est(2h)
  ☐ Active task @started(26-12-30 15:00) @est(30m)
  ✔ Finished task @done(26-12-30 14:00)
  ✘ Dropped task @cancelled(26-12-30 13:00)

Archive:
  ✔ Old task @done(26-12-29 10:00)
";
        let doc = ParsedDoc::parse(src, &Config::default());
        assert_eq!(doc.projects.len(), 1);
        let p = &doc.projects[0];
        assert_eq!(p.name, "Project A");
        assert_eq!(p.open, 2);
        assert_eq!(p.done, 1);
        assert_eq!(p.cancelled, 1);
        assert_eq!(p.percentage(), 50);
        assert_eq!(p.remaining_est_secs, 9_000);
        assert_eq!(doc.archive_line, Some(6));
        assert_eq!(doc.doing_tasks().len(), 1);
        assert_eq!(doc.doing_tasks()[0].title, "Active task");
        assert_eq!(doc.critical_tasks().len(), 1);
        assert_eq!(doc.critical_tasks()[0].title, "Build parser");
    }

    #[test]
    fn parses_cjk_tags_with_exact_char_offsets() {
        let line = "  ☐ 实现中文任务 @critical @started(26-12-30 15:30)";
        let tags = parse_tags(line);
        assert_eq!(tags.len(), 2);
        assert_eq!(tags[0].name, "critical");
        let chars: Vec<char> = line.chars().collect();
        let slice0: String = chars[tags[0].start_char..tags[0].end_char].iter().collect();
        let slice1: String = chars[tags[1].start_char..tags[1].end_char].iter().collect();
        assert_eq!(slice0, "@critical");
        assert_eq!(slice1, "@started(26-12-30 15:30)");
    }

    #[test]
    fn parses_nested_task_hierarchy_parent_paths_and_subtask_stats() {
        let src = "\
☐ 一级todo @started(26-12-31 10:46)
    ☐ 1.1 @est(30m)
    ☐ 1.2
        ✔ 1.2.1 @done(26-12-31 10:50)
        ☐ 1.2.2 @est(1h)
☐ 2# @started(26-12-31 10:46)
    ☐ 2.1
";
        let doc = ParsedDoc::parse(src, &Config::default());
        let t0 = doc.task_at(0).unwrap();
        assert_eq!(t0.parent_line, None);
        assert!(t0.parent_tasks.is_empty());
        assert_eq!(t0.subtask_stats.open, 3);
        assert_eq!(t0.subtask_stats.done, 1);
        assert_eq!(t0.subtask_stats.total(), 4);
        assert_eq!(t0.subtask_stats.percentage(), 25);
        assert_eq!(t0.subtask_stats.remaining_est_secs, 5_400);

        let t2 = doc.task_at(2).unwrap();
        assert_eq!(t2.parent_line, Some(0));
        assert_eq!(t2.parent_tasks, vec!["一级todo"]);
        assert_eq!(t2.subtask_stats.open, 1);
        assert_eq!(t2.subtask_stats.done, 1);
        assert_eq!(t2.subtask_stats.total(), 2);

        let t4 = doc.task_at(4).unwrap();
        assert_eq!(t4.parent_line, Some(2));
        assert_eq!(t4.parent_tasks, vec!["一级todo", "1.2"]);
        assert!(doc.has_doing_ancestor(4));
        assert_eq!(doc.descendant_task_lines(0), vec![1, 2, 3, 4]);
        assert_eq!(doc.detect_indent_step("  "), "    ");

        let t5 = doc.task_at(5).unwrap();
        assert_eq!(t5.parent_line, None);
        assert_eq!(t5.subtask_stats.open, 1);
    }
}
