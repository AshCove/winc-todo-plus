use std::fs;
use std::path::{Path, PathBuf};

use crate::workspace::{is_ignored_dir_name, is_todo_file, relative_display};

const MAX_SCAN_DEPTH: usize = 12;
const MAX_SCANNED_FILES: usize = 2_000;
const MAX_TOTAL_MATCHES: usize = 500;
const MAX_FILE_BYTES: u64 = 512 * 1024;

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

pub fn scan_workspace_embedded(roots: &[PathBuf], tags: &[String]) -> Vec<EmbeddedFile> {
    if tags.is_empty() {
        return Vec::new();
    }
    let normalized_tags: Vec<String> = tags
        .iter()
        .map(|t| t.trim().to_ascii_uppercase())
        .filter(|t| !t.is_empty())
        .collect();
    if normalized_tags.is_empty() {
        return Vec::new();
    }

    let mut files_scanned = 0usize;
    let mut total_matches = 0usize;
    let mut out = Vec::new();

    for root in roots {
        if !root.is_dir() {
            continue;
        }
        walk_embedded_dir(
            root,
            0,
            roots,
            &normalized_tags,
            &mut files_scanned,
            &mut total_matches,
            &mut out,
        );
        if files_scanned >= MAX_SCANNED_FILES || total_matches >= MAX_TOTAL_MATCHES {
            break;
        }
    }

    out.sort_by(|a, b| a.display.cmp(&b.display));
    out
}

fn walk_embedded_dir(
    dir: &Path,
    depth: usize,
    roots: &[PathBuf],
    tags: &[String],
    files_scanned: &mut usize,
    total_matches: &mut usize,
    out: &mut Vec<EmbeddedFile>,
) {
    if depth > MAX_SCAN_DEPTH
        || *files_scanned >= MAX_SCANNED_FILES
        || *total_matches >= MAX_TOTAL_MATCHES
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
        if *files_scanned >= MAX_SCANNED_FILES || *total_matches >= MAX_TOTAL_MATCHES {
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
                walk_embedded_dir(
                    &path,
                    depth + 1,
                    roots,
                    tags,
                    files_scanned,
                    total_matches,
                    out,
                );
            }
            continue;
        }
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_FILE_BYTES {
            continue;
        }
        if !should_scan_code_file(&path) {
            continue;
        }
        *files_scanned += 1;

        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        let probe_len = bytes.len().min(512);
        if bytes[..probe_len].contains(&0) {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&bytes) else {
            continue;
        };

        let path_str = path.to_string_lossy().into_owned();
        let display = relative_display(&path, roots);
        if let Some(mut file) = scan_text_for_embedded(&path_str, &display, text, tags) {
            let room = MAX_TOTAL_MATCHES.saturating_sub(*total_matches);
            file.items.truncate(room);
            *total_matches += file.items.len();
            if !file.items.is_empty() {
                out.push(file);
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
}
