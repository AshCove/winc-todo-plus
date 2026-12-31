use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub box_symbol: String,
    pub done_symbol: String,
    pub cancelled_symbol: String,
    pub timekeeping_enabled: bool,
    pub statistics_enabled: bool,
    pub gutter_icons: bool,
    pub indentation: String,
    pub default_file_name: String,
    pub embedded_enabled: bool,
    pub embedded_tags: Vec<String>,
    pub files_show_finished: bool,
    pub projects_hide_empty: bool,
    pub projects_hide_done: bool,
    pub projects_open_new_window: bool,
    pub cascade_done: bool,
    pub auto_complete_parent: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            box_symbol: "☐".to_owned(),
            done_symbol: "✔".to_owned(),
            cancelled_symbol: "✘".to_owned(),
            timekeeping_enabled: true,
            statistics_enabled: true,
            gutter_icons: true,
            indentation: "  ".to_owned(),
            default_file_name: "TODO".to_owned(),
            embedded_enabled: true,
            embedded_tags: vec![
                "TODO".to_owned(),
                "FIXME".to_owned(),
                "HACK".to_owned(),
                "BUG".to_owned(),
            ],
            files_show_finished: false,
            projects_hide_empty: true,
            projects_hide_done: true,
            projects_open_new_window: true,
            cascade_done: true,
            auto_complete_parent: true,
        }
    }
}

impl Config {
    pub fn tab_width(&self) -> usize {
        if self.indentation == "    " || self.indentation == "\t" {
            4
        } else {
            2
        }
    }
    pub fn update_from_settings(&mut self, settings: &Value) {
        let Some(map) = settings.as_object() else {
            return;
        };
        if let Some(s) = map.get("symbols.box").and_then(Value::as_str) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                self.box_symbol = trimmed.to_owned();
            }
        }
        if let Some(s) = map.get("symbols.done").and_then(Value::as_str) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                self.done_symbol = trimmed.to_owned();
            }
        }
        if let Some(s) = map.get("symbols.cancelled").and_then(Value::as_str) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                self.cancelled_symbol = trimmed.to_owned();
            }
        }
        if let Some(s) = map.get("indentation").and_then(Value::as_str) {
            self.indentation = match s {
                "4 spaces" => "    ".to_owned(),
                "tab" => "\t".to_owned(),
                _ => "  ".to_owned(),
            };
        }
        if let Some(b) = map.get("timekeeping.enabled").and_then(Value::as_bool) {
            self.timekeeping_enabled = b;
        }
        if let Some(b) = map.get("statistics.enabled").and_then(Value::as_bool) {
            self.statistics_enabled = b;
        }
        if let Some(b) = map.get("decorations.gutterIcons").and_then(Value::as_bool) {
            self.gutter_icons = b;
        }
        if let Some(s) = map.get("file.name").and_then(Value::as_str) {
            let trimmed = s.trim();
            if !trimmed.is_empty() && !trimmed.contains('/') && !trimmed.contains('\\') {
                self.default_file_name = trimmed.to_owned();
            }
        }
        if let Some(b) = map.get("embedded.enabled").and_then(Value::as_bool) {
            self.embedded_enabled = b;
        }
        if let Some(s) = map.get("embedded.tags").and_then(Value::as_str) {
            let parsed: Vec<String> = s
                .split(',')
                .map(|part| part.trim().to_ascii_uppercase())
                .filter(|part| !part.is_empty())
                .collect();
            if !parsed.is_empty() {
                self.embedded_tags = parsed;
            }
        }
        if let Some(b) = map.get("files.showFinished").and_then(Value::as_bool) {
            self.files_show_finished = b;
        }
        if let Some(b) = map.get("projects.hideEmpty").and_then(Value::as_bool) {
            self.projects_hide_empty = b;
        }
        if let Some(b) = map.get("projects.hideDone").and_then(Value::as_bool) {
            self.projects_hide_done = b;
        }
        if let Some(b) = map.get("projects.openInNewWindow").and_then(Value::as_bool) {
            self.projects_open_new_window = b;
        }
        if let Some(b) = map.get("hierarchy.cascadeDone").and_then(Value::as_bool) {
            self.cascade_done = b;
        }
        if let Some(b) = map
            .get("hierarchy.autoCompleteParent")
            .and_then(Value::as_bool)
        {
            self.auto_complete_parent = b;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn hierarchy_settings_default_true_and_update_from_settings() {
        let mut cfg = Config::default();
        assert!(cfg.cascade_done);
        assert!(cfg.auto_complete_parent);
        assert_eq!(cfg.tab_width(), 2);

        cfg.update_from_settings(&json!({
            "indentation": "4 spaces",
            "hierarchy.cascadeDone": false,
            "hierarchy.autoCompleteParent": false
        }));
        assert!(!cfg.cascade_done);
        assert!(!cfg.auto_complete_parent);
        assert_eq!(cfg.tab_width(), 4);
    }
}
