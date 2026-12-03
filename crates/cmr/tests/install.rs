//! `cmr install` / `cmr uninstall` against a temporary config directory,
//! and the import and backup commands.

mod common;

use std::path::Path;

use common::*;
use serde_json::{json, Value};

fn read(p: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

fn files_under(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                out.push(p.strip_prefix(root).unwrap().display().to_string());
            }
        }
    }
    out.sort();
    out
}

#[test]
fn install_writes_only_into_the_config_dir_and_uninstall_removes_it() {
    let env = Env::new(&none_config());
    let cfg = env.tmp.path().join("claude-config");
    std::fs::create_dir_all(cfg.join("plugins")).unwrap();
    // Someone else's settings and plugins, which must survive.
    std::fs::write(
        cfg.join("settings.json"),
        r#"{"theme": "dark", "enabledPlugins": {"other@market": true}, "env": {"A": "1"}}"#,
    )
    .unwrap();
    std::fs::write(
        cfg.join("plugins/installed_plugins.json"),
        r#"{"version": 2, "plugins": {"other@market": [{"scope": "user", "installPath": "/x"}]}}"#,
    )
    .unwrap();
    let before_home = files_under(&env.home);

    let out = env.run(&["install", "--config-dir", cfg.to_str().unwrap()]);
    assert!(out.status.success(), "{out:?}");

    let settings = read(&cfg.join("settings.json"));
    assert_eq!(settings["theme"], "dark");
    assert_eq!(settings["env"]["A"], "1");
    assert_eq!(settings["enabledPlugins"]["other@market"], true);
    assert_eq!(settings["enabledPlugins"]["cmr@cmr"], true);
    let installed = read(&cfg.join("plugins/installed_plugins.json"));
    assert!(installed["plugins"]["other@market"].is_array());
    let entry = &installed["plugins"]["cmr@cmr"][0];
    assert_eq!(entry["scope"], "user");
    let install_path = entry["installPath"].as_str().unwrap();
    assert!(Path::new(install_path).starts_with(&cfg));
    let known = read(&cfg.join("plugins/known_marketplaces.json"));
    assert_eq!(known["cmr"]["source"]["source"], "directory");

    // The hooks call this binary by its full path, with the data dir pinned
    // (CMR_DATA_DIR is set in the test environment).
    let hooks = read(&Path::new(install_path).join("hooks/hooks.json"));
    let cmd = hooks["hooks"]["SessionStart"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap();
    let bin = std::fs::canonicalize(BIN).unwrap();
    assert!(cmd.contains(&bin.display().to_string()), "{cmd}");
    assert!(cmd.contains("--data-dir"), "{cmd}");
    assert!(cmd.ends_with("hook claude-code SessionStart"), "{cmd}");
    for event in [
        "UserPromptSubmit",
        "PreToolUse",
        "PostToolUse",
        "PostToolUseFailure",
        "Stop",
        "SubagentStop",
        "SessionEnd",
    ] {
        assert!(hooks["hooks"][event].is_array(), "{event}");
    }
    let mcp = read(&Path::new(install_path).join(".mcp.json"));
    assert_eq!(
        mcp["mcpServers"]["cmr"]["args"]
            .as_array()
            .unwrap()
            .last()
            .unwrap(),
        "mcp"
    );
    assert!(Path::new(install_path)
        .join("skills/mem-search/SKILL.md")
        .is_file());
    // Nothing was written in HOME (the config dir here is elsewhere).
    assert_eq!(files_under(&env.home), before_home);

    // Installing again changes nothing but times.
    let out = env.run(&["install", "--config-dir", cfg.to_str().unwrap()]);
    assert!(out.status.success());
    assert_eq!(read(&cfg.join("settings.json")), settings);

    // Some memory, then uninstall: the plugin goes, the memory stays.
    let stdin = json!({"hook_event_name": "UserPromptSubmit", "session_id": "i-1",
        "cwd": env.project.display().to_string(), "prompt": "remember me"})
    .to_string();
    env.hook_raw("UserPromptSubmit", &stdin);
    let out = env.run(&["uninstall", "--config-dir", cfg.to_str().unwrap()]);
    assert!(out.status.success(), "{out:?}");
    assert!(!cfg.join("plugins/marketplaces/cmr").exists());
    assert!(!cfg.join("plugins/cache/cmr").exists());
    let settings = read(&cfg.join("settings.json"));
    assert_eq!(settings["enabledPlugins"], json!({"other@market": true}));
    assert_eq!(settings["theme"], "dark");
    let installed = read(&cfg.join("plugins/installed_plugins.json"));
    assert!(installed["plugins"].get("cmr@cmr").is_none());
    assert!(installed["plugins"]["other@market"].is_array());
    assert!(read(&cfg.join("plugins/known_marketplaces.json"))
        .get("cmr")
        .is_none());
    assert!(env.data.join("memory.db").exists(), "memory must be kept");

    // --purge deletes the data directory too.
    let out = env.run(&[
        "uninstall",
        "--config-dir",
        cfg.to_str().unwrap(),
        "--purge",
    ]);
    assert!(out.status.success(), "{out:?}");
    assert!(!env.data.exists());
}

#[test]
fn a_broken_settings_file_is_never_overwritten() {
    let env = Env::new(&none_config());
    let cfg = env.tmp.path().join("claude-config");
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::write(cfg.join("settings.json"), "{ not json").unwrap();
    let out = env.run(&["install", "--config-dir", cfg.to_str().unwrap()]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("not a JSON object"));
    assert_eq!(
        std::fs::read_to_string(cfg.join("settings.json")).unwrap(),
        "{ not json"
    );
    assert!(!cfg.join("plugins").exists(), "nothing may be written");
}

#[test]
fn print_writes_nothing() {
    let env = Env::new(&none_config());
    let cfg = env.tmp.path().join("claude-config");
    let out = env.run(&["install", "--config-dir", cfg.to_str().unwrap(), "--print"]);
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("==> plugin/hooks/hooks.json <=="));
    assert!(text.contains("hook claude-code PostToolUse"));
    assert!(!cfg.exists());
}

const SEEDED: &str = include_str!("../../cmr-import/tests/fixtures/claude-mem-v77-seeded.sql");

#[test]
fn import_and_backup_commands() {
    let env = Env::new(&none_config());
    let src = env.tmp.path().join("claude-mem");
    std::fs::create_dir_all(&src).unwrap();
    rusqlite::Connection::open(src.join("claude-mem.db"))
        .unwrap()
        .execute_batch(SEEDED)
        .unwrap();
    std::fs::write(
        src.join("settings.json"),
        r#"{"CLAUDE_MEM_CONTEXT_OBSERVATIONS": "20"}"#,
    )
    .unwrap();

    let dry = env.run(&["import", "claude-mem", src.to_str().unwrap(), "--dry-run"]);
    assert!(dry.status.success(), "{dry:?}");
    assert!(String::from_utf8_lossy(&dry.stdout).contains("would import"));
    let out = env.run(&["import", "claude-mem", src.to_str().unwrap()]);
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("observations: 4 new"), "{text}");
    assert!(
        text.contains("cmr config set context.observations '20'"),
        "{text}"
    );
    let again = env.run(&["import", "claude-mem", src.to_str().unwrap()]);
    assert!(String::from_utf8_lossy(&again.stdout).contains("observations: 0 new, 4 already here"));

    // Imported records are searchable from the CLI.
    let found = env.run(&["search", "cookie", "--project", "shop"]);
    let found = String::from_utf8(found.stdout).unwrap();
    assert!(found.contains("session cookie"), "{found}");

    // Merge: "blog" records become readable from "shop".
    let out = env.run(&["merge-project", "blog", "shop"]);
    assert!(out.status.success(), "{out:?}");
    let found = env.run(&["search", "RSS", "--project", "shop"]);
    assert!(String::from_utf8_lossy(&found.stdout).contains("RSS feed"));

    let backup = env.tmp.path().join("b/memory-copy.db");
    let out = env.run(&["backup", backup.to_str().unwrap()]);
    assert!(out.status.success(), "{out:?}");
    let n: i64 = rusqlite::Connection::open(&backup)
        .unwrap()
        .query_row("SELECT COUNT(*) FROM observations", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 4);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&backup).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    // Never overwrites.
    assert!(!env
        .run(&["backup", backup.to_str().unwrap()])
        .status
        .success());
}
