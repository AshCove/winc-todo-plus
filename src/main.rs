mod actions;
mod app;
mod config;
mod decorations;
mod embedded;
mod parser;
mod projects;
mod protocol;
mod time_util;
mod workspace;

use std::io::{self, BufReader};
use std::time::Duration;

use app::App;
use protocol::{Host, Incoming, event_channel};

fn run_selftest() -> Result<(), String> {
    use actions::{TodoAction, apply_action};
    use config::Config;
    use embedded::extract_embedded_from_line;
    use parser::ParsedDoc;
    use time_util::parse_timestamp;

    let cfg = Config::default();
    let t1 = parse_timestamp("26-12-30 15:00:48").ok_or("timestamp parse failed")?;
    let t2 = parse_timestamp("26-12-30 16:30:48").ok_or("timestamp parse failed")?;

    let src = "Release:\n  ☐ Low @low\n  ☐ Ship v0.3 @critical @est(1h30m)\n";
    let doc = ParsedDoc::parse(src, &cfg);
    if doc.projects.len() != 1 || doc.critical_tasks().len() != 1 {
        return Err("parser selftest failed".to_owned());
    }

    let start_edits = apply_action(src, &[(3, 3)], TodoAction::ToggleStart, &cfg, t1);
    if start_edits.len() != 1 || !start_edits[0].text.contains("@started(26-12-30 15:00:48)") {
        return Err("toggle-start selftest failed".to_owned());
    }

    let started = format!("Release:\n  ☐ Low @low\n{}\n", start_edits[0].text);
    let done_edits = apply_action(&started, &[(3, 3)], TodoAction::ToggleDone, &cfg, t2);
    if done_edits.len() != 1 || !done_edits[0].text.contains("@lasted(1h30m)") {
        return Err("toggle-done selftest failed".to_owned());
    }

    let nested = "☐ Parent\n    ☐ Child 1\n    ☐ Child 2\n";
    let cascade_edits = apply_action(nested, &[(1, 1)], TodoAction::ToggleDone, &cfg, t2);
    if cascade_edits.len() != 3 {
        return Err("hierarchy cascade selftest failed".to_owned());
    }

    let tags = vec!["TODO".to_owned(), "FIXME".to_owned()];
    let emb = extract_embedded_from_line("  // TODO: verify release binary", &tags)
        .ok_or("embedded scanner selftest failed")?;
    if emb.0 != "TODO" {
        return Err("embedded tag mismatch".to_owned());
    }

    // Verify JSON-RPC Content-Length framing roundtrip.
    let payload = serde_json::json!({"jsonrpc": "2.0", "method": "winc/exit", "params": {}});
    let bytes = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
    let mut framed = Vec::new();
    protocol::write_frame(&mut framed, &bytes).map_err(|e| e.to_string())?;
    let decoded = protocol::read_frame(io::Cursor::new(framed)).ok_or("frame decode failed")?;
    if decoded != payload {
        return Err("frame roundtrip mismatch".to_owned());
    }

    println!("winc-todo-plus selftest ok");
    Ok(())
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--selftest") {
        if let Err(err) = run_selftest() {
            eprintln!("selftest failed: {err}");
            std::process::exit(1);
        }
        return;
    }

    let host = Host::stdio();
    let (tx, rx) = event_channel();

    let reader = host.spawn_reader(BufReader::new(io::stdin()), tx.clone());
    let _ticker = host.spawn_ticker(Duration::from_secs(1), tx.clone());

    let mut app = App::with_event_tx(host.clone(), tx);

    for event in rx {
        match event {
            Incoming::Notification { method, params } => {
                app.handle_notification(&method, params);
            }
            Incoming::Request { id, method, params } => {
                app.handle_request(id, &method, params);
            }
            Incoming::Response { id, result, error } => {
                app.handle_response(id, result, error);
            }
            Incoming::EmbeddedScanComplete { generation, result } => {
                app.handle_embedded_scan_complete(generation, result);
            }
            Incoming::Tick => {
                app.on_tick();
            }
            Incoming::Exit => {
                break;
            }
        }
    }

    host.shutdown();
    let _ = reader.join();
}
