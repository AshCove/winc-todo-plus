use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::workspace::{is_ignored_dir_name, is_todo_file, normalize_path, relative_display};

const MAX_SCAN_DEPTH: usize = 12;
pub const MAX_SCANNED_FILES: usize = 2_000;
pub const MAX_TOTAL_MATCHES: usize = 500;
pub const MAX_FILE_BYTES: u64 = 512 * 1024;

const BINARY_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "ico", "bmp", "svg", "pdf", "zip", "tar", "gz", "tgz",
    "bz2", "xz", "7z", "rar", "wasm", "exe", "dll", "so", "dylib", "a", "o", "rlib", "rmeta",
    "class", "jar", "pyc", "pyo", "ttf", "otf", "woff", "woff2", "mp3", "mp4", "wav", "mov", "avi",
    "mkv", "sqlite", "db", "lock", "icns",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbeddedTodo {
    pub path: String,
    pub display: String,
    /// 1-based line number.
    pub line: usize,
    /// 1-based char column of the matched keyword.
    pub column: usize,
    pub tag: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbeddedFile {
    pub path: String,
    pub display: String,
    pub items: Vec<EmbeddedTodo>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EmbeddedScanResult {
    pub files: Vec<EmbeddedFile>,
    pub files_scanned: usize,
    pub total_matches: usize,
    pub truncated_by_files: bool,
    pub truncated_by_matches: bool,
}

struct EmbeddedWalkState<'a> {
    max_files: usize,
    max_matches: usize,
    files_scanned: usize,
    total_matches: usize,
    truncated_by_files: bool,
    truncated_by_matches: bool,
    cancel: Option<&'a AtomicBool>,
    seen: HashSet<PathBuf>,
    out: Vec<EmbeddedFile>,
}

impl EmbeddedWalkState<'_> {
    fn is_cancelled(&self) -> bool {
        self.cancel.is_some_and(|flag| flag.load(Ordering::Relaxed))
    }
}

/// Reads a regular UTF-8 text file up to `MAX_FILE_BYTES` without ever allocating for oversized files.
pub fn read_bounded_code_file(path: &Path) -> Option<String> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink()
        || !meta.is_file()
        || meta.len() == 0
        || meta.len() > MAX_FILE_BYTES
    {
        return None;
    }
    let file = File::open(path).ok()?;
    let cap = (meta.len() as usize).min(MAX_FILE_BYTES as usize);
    let mut bytes = Vec::with_capacity(cap);
    file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if bytes.is_empty() || bytes.len() as u64 > MAX_FILE_BYTES {
        return None;
    }
    let probe_len = bytes.len().min(512);
    if bytes[..probe_len].contains(&0) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

pub fn scan_workspace_embedded(roots: &[PathBuf], tags: &[String]) -> EmbeddedScanResult {
    scan_workspace_embedded_cancellable(roots, tags, None)
}

pub fn scan_workspace_embedded_cancellable(
    roots: &[PathBuf],
    tags: &[String],
    cancel: Option<&AtomicBool>,
) -> EmbeddedScanResult {
    scan_workspace_embedded_with_limits_cancellable(
        roots,
        tags,
        MAX_SCANNED_FILES,
        MAX_TOTAL_MATCHES,
        cancel,
    )
}

#[cfg(test)]
pub fn scan_workspace_embedded_with_limits(
    roots: &[PathBuf],
    tags: &[String],
    max_files: usize,
    max_matches: usize,
) -> EmbeddedScanResult {
    scan_workspace_embedded_with_limits_cancellable(roots, tags, max_files, max_matches, None)
}

fn scan_workspace_embedded_with_limits_cancellable(
    roots: &[PathBuf],
    tags: &[String],
    max_files: usize,
    max_matches: usize,
    cancel: Option<&AtomicBool>,
) -> EmbeddedScanResult {
    if tags.is_empty() {
        return EmbeddedScanResult::default();
    }
    let normalized_tags: Vec<String> = tags
        .iter()
        .map(|t| t.trim().to_ascii_uppercase())
        .filter(|t| !t.is_empty())
        .collect();
    if normalized_tags.is_empty() {
        return EmbeddedScanResult::default();
    }

    let mut state = EmbeddedWalkState {
        max_files,
        max_matches,
        files_scanned: 0,
        total_matches: 0,
        truncated_by_files: false,
        truncated_by_matches: false,
        cancel,
        seen: HashSet::new(),
        out: Vec::new(),
    };

    for root in roots {
        if state.is_cancelled() {
            break;
        }
        if !root.is_dir() {
            continue;
        }
        walk_embedded_dir(root, 0, roots, &normalized_tags, &mut state);
        if state.is_cancelled() || state.truncated_by_files || state.truncated_by_matches {
            break;
        }
    }

    state.out.sort_by(|a, b| a.display.cmp(&b.display));
    EmbeddedScanResult {
        files: state.out,
        files_scanned: state.files_scanned,
        total_matches: state.total_matches,
        truncated_by_files: state.truncated_by_files,
        truncated_by_matches: state.truncated_by_matches,
    }
}

fn walk_embedded_dir(
    dir: &Path,
    depth: usize,
    roots: &[PathBuf],
    tags: &[String],
    state: &mut EmbeddedWalkState<'_>,
) {
    if depth > MAX_SCAN_DEPTH
        || state.is_cancelled()
        || state.truncated_by_files
        || state.truncated_by_matches
    {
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
        if state.is_cancelled() || state.truncated_by_files || state.truncated_by_matches {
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
                walk_embedded_dir(&path, depth + 1, roots, tags, state);
            }
            continue;
        }
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_FILE_BYTES {
            continue;
        }
        if !should_scan_code_file(&path) {
            continue;
        }
        let normalized = normalize_path(&path);
        if !state.seen.insert(normalized.clone()) {
            continue;
        }
        if state.files_scanned >= state.max_files {
            state.truncated_by_files = true;
            return;
        }
        if state.total_matches >= state.max_matches {
            state.truncated_by_matches = true;
            return;
        }
        state.files_scanned += 1;

        let Some(text) = read_bounded_code_file(&normalized) else {
            continue;
        };

        let path_str = normalized.to_string_lossy().into_owned();
        let display = relative_display(&normalized, roots);
        if let Some(mut file) = scan_text_for_embedded(&path_str, &display, &text, tags) {
            let room = state.max_matches.saturating_sub(state.total_matches);
            if file.items.len() > room {
                file.items.truncate(room);
                state.truncated_by_matches = true;
            }
            state.total_matches += file.items.len();
            if !file.items.is_empty() {
                state.out.push(file);
            }
        }
    }
}

pub fn should_scan_code_file(path: &Path) -> bool {
    if is_todo_file(path) {
        return false;
    }
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        if name.ends_with(".min.js") || name.ends_with(".min.css") {
            return false;
        }
        if matches!(
            name,
            "Cargo.lock" | "package-lock.json" | "pnpm-lock.yaml" | "yarn.lock"
        ) {
            return false;
        }
    }
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        let lower = ext.to_ascii_lowercase();
        if BINARY_EXTENSIONS.contains(&lower.as_str()) {
            return false;
        }
    }
    true
}

pub fn scan_text_for_embedded(
    path: &str,
    display: &str,
    text: &str,
    tags: &[String],
) -> Option<EmbeddedFile> {
    let is_markdown = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "md" | "markdown" | "mdx"));
    let mut items = Vec::new();
    for (idx, raw_line) in text.lines().enumerate() {
        if let Some((tag, msg, col)) = extract_embedded_from_line_opts(raw_line, tags, !is_markdown)
        {
            items.push(EmbeddedTodo {
                path: path.to_owned(),
                display: display.to_owned(),
                line: idx + 1,
                column: col,
                tag,
                text: msg,
            });
        }
    }
    (!items.is_empty()).then(|| EmbeddedFile {
        path: path.to_owned(),
        display: display.to_owned(),
        items,
    })
}

/// Extracts a code-comment embedded todo (e.g. `// TODO: fix cache`, `# FIXME(a): edge case`).
pub fn extract_embedded_from_line(line: &str, tags: &[String]) -> Option<(String, String, usize)> {
    extract_embedded_from_line_opts(line, tags, true)
}

fn extract_embedded_from_line_opts(
    line: &str,
    tags: &[String],
    allow_hash_comment: bool,
) -> Option<(String, String, usize)> {
    let comment_start = find_comment_body_byte_offset(line, allow_hash_comment)?;
    let comment_body = line.get(comment_start..)?;
    let trimmed_offset = comment_body.len() - comment_body.trim_start().len();
    let body = comment_body.get(trimmed_offset..)?;
    let body_byte_in_line = comment_start + trimmed_offset;

    // Strip leading doc-comment markers like `/`, `!`, `*`.
    let clean_offset = body
        .char_indices()
        .find(|&(_, c)| !matches!(c, '/' | '!' | '*' | '#' | '-' | ' ' | '\t'))
        .map_or(body.len(), |(i, _)| i);
    let candidate = body.get(clean_offset..)?;
    let cand_byte_in_line = body_byte_in_line + clean_offset;

    for tag in tags {
        let Some(prefix) = candidate.get(..tag.len()) else {
            continue;
        };
        if !prefix.eq_ignore_ascii_case(tag) {
            continue;
        }
        let rest = candidate.get(tag.len()..).unwrap_or("");
        // Require a clean delimiter after the keyword: `:`, `(`, whitespace, or end of line.
        let valid_boundary = rest.is_empty()
            || rest.starts_with(':')
            || rest.starts_with('(')
            || rest.starts_with(' ')
            || rest.starts_with('\t');
        if !valid_boundary {
            continue;
        }

        // Clean trailing block-comment closers `*/` or `-->`.
        let mut msg = rest.trim();
        if let Some(stripped) = msg.strip_suffix("*/") {
            msg = stripped.trim_end();
        }
        if let Some(stripped) = msg.strip_suffix("-->") {
            msg = stripped.trim_end();
        }
        if let Some(stripped) = msg.strip_prefix(':') {
            msg = stripped.trim_start();
        }

        let display_msg = if msg.is_empty() {
            tag.clone()
        } else {
            msg.to_owned()
        };
        let col = line
            .get(..cand_byte_in_line)
            .map_or(1, |s| s.chars().count() + 1);
        return Some((tag.clone(), display_msg, col));
    }

    None
}

fn find_comment_body_byte_offset(line: &str, allow_hash_comment: bool) -> Option<usize> {
    let trimmed = line.trim_start();
    let indent = line.len() - trimmed.len();

    // Leading comment markers (most reliable, avoids strings/URLs).
    for marker in ["///", "//!", "//", "/*", "<!--", "--"] {
        if trimmed.starts_with(marker) {
            return Some(indent + marker.len());
        }
    }
    if allow_hash_comment && trimmed.starts_with('#') {
        return Some(indent + 1);
    }
    // JSDoc / Rustdoc block comment continuation line: ` * TODO: ...`
    if trimmed.starts_with("* ") || trimmed.starts_with("*\t") {
        return Some(indent + 1);
    }

    // Inline comment after code: look for ` // `, ` /* `, ` # ` outside simple quotes.
    let bytes = line.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && (in_single || in_double) {
            i += 2;
            continue;
        }
        if b == b'"' && !in_single {
            in_double = !in_double;
        } else if b == b'\'' && !in_double {
            in_single = !in_single;
        } else if !in_single && !in_double {
            if i + 1 < bytes.len() && b == b'/' && bytes[i + 1] == b'/' {
                // Skip `http://` / `https://`.
                if i == 0 || bytes[i - 1] != b':' {
                    return Some(i + 2);
                }
            }
            if i + 1 < bytes.len() && b == b'/' && bytes[i + 1] == b'*' {
                return Some(i + 2);
            }
            if allow_hash_comment && b == b'#' && (i == 0 || bytes[i - 1].is_ascii_whitespace()) {
                return Some(i + 1);
            }
        }
        i += 1;
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags() -> Vec<String> {
        vec!["TODO".into(), "FIXME".into(), "HACK".into(), "BUG".into()]
    }

    #[test]
    fn extracts_various_comment_styles() {
        let t = tags();
        let r1 = extract_embedded_from_line("    // TODO: support remote files", &t).unwrap();
        assert_eq!(r1.0, "TODO");
        assert_eq!(r1.1, "support remote files");

        let r2 =
            extract_embedded_from_line("let x = 1; // FIXME(alice): handle overflow", &t).unwrap();
        assert_eq!(r2.0, "FIXME");
        assert_eq!(r2.1, "(alice): handle overflow");

        let r3 = extract_embedded_from_line("  /* HACK: temporary workaround */", &t).unwrap();
        assert_eq!(r3.0, "HACK");
        assert_eq!(r3.1, "temporary workaround");

        let r4 = extract_embedded_from_line("  # BUG: 排查中文路径问题", &t).unwrap();
        assert_eq!(r4.0, "BUG");
        assert_eq!(r4.1, "排查中文路径问题");

        // Must NOT match URLs or strings or normal identifiers.
        assert!(
            extract_embedded_from_line("let url = \"https://example.com//TODO\";", &t).is_none()
        );
        assert!(extract_embedded_from_line("let todo_count = 5;", &t).is_none());

        // Must NOT panic on non-ASCII / CJK / emoji comments when checking ASCII tag lengths.
        assert!(extract_embedded_from_line("# 发布到 Winc 官方插件市场", &t).is_none());
        assert!(extract_embedded_from_line("// 中文注释测试", &t).is_none());
        assert!(extract_embedded_from_line("// 🚀 快速测试", &t).is_none());
    }

    #[test]
    fn skips_markdown_hash_headings_but_keeps_html_comments() {
        let t = tags();
        let md = "# TODO List\n## FIXME Notes\n<!-- TODO: update screenshot -->\n";
        let file = scan_text_for_embedded("/repo/README.md", "README.md", md, &t).unwrap();
        assert_eq!(file.items.len(), 1);
        assert_eq!(file.items[0].line, 3);
        assert_eq!(file.items[0].text, "update screenshot");
    }

    #[test]
    fn reports_truncation_for_file_and_match_limits() {
        let base = std::env::temp_dir().join(format!("winc_todo_emb_lim_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        fs::write(base.join("a.rs"), "// TODO: first\n// TODO: second\n").unwrap();
        fs::write(base.join("b.rs"), "// TODO: third\n// TODO: fourth\n").unwrap();
        fs::write(base.join("c.rs"), "// TODO: fifth\n").unwrap();

        let t = tags();
        let roots = std::slice::from_ref(&base);

        // Exact fit: not truncated.
        let exact = scan_workspace_embedded_with_limits(roots, &t, 3, 5);
        assert_eq!(exact.total_matches, 5);
        assert!(!exact.truncated_by_files);
        assert!(!exact.truncated_by_matches);

        // Hit file limit (2 files scanned, 3rd skipped).
        let file_cap = scan_workspace_embedded_with_limits(roots, &t, 2, 10);
        assert_eq!(file_cap.files_scanned, 2);
        assert!(file_cap.truncated_by_files);
        assert!(!file_cap.truncated_by_matches);

        // Hit match limit (3 matches out of 5).
        let match_cap = scan_workspace_embedded_with_limits(roots, &t, 10, 3);
        assert_eq!(match_cap.total_matches, 3);
        assert!(match_cap.truncated_by_matches);
        assert!(!match_cap.truncated_by_files);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn deduplicates_files_across_overlapping_workspace_roots() {
        let base = std::env::temp_dir().join(format!("winc_todo_emb_dup_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let src = base.join("src");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("main.rs"), "// TODO: only count once\n").unwrap();

        let t = tags();
        let roots = vec![base.clone(), src.clone()];
        let scan = scan_workspace_embedded_with_limits(&roots, &t, 10, 10);
        assert_eq!(scan.files_scanned, 1);
        assert_eq!(scan.total_matches, 1);
        assert_eq!(scan.files.len(), 1);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn read_bounded_code_file_rejects_oversized_files_without_loading_them() {
        let base = std::env::temp_dir().join(format!("winc_todo_emb_big_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let huge = base.join("huge.rs");
        let content = vec![b'a'; (MAX_FILE_BYTES as usize) + 64];
        fs::write(&huge, &content).unwrap();

        assert!(read_bounded_code_file(&huge).is_none());

        let ok = base.join("ok.rs");
        fs::write(&ok, "// TODO: fits\n").unwrap();
        assert_eq!(
            read_bounded_code_file(&ok).as_deref(),
            Some("// TODO: fits\n")
        );

        let _ = fs::remove_dir_all(&base);
    }
}
