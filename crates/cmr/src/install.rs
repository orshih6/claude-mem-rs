//! `cmr install` and `cmr uninstall`: register cmr as a Claude Code plugin
//! in a config directory the user names, and remove it again.
//!
//! The plugin is the template in `crates/cmr/plugin/` (hooks, the MCP
//! server, the `mem-search` skill) with `cmr` replaced by the absolute path
//! of this binary, so hooks work whatever PATH Claude Code has. It is
//! registered the way claude-mem's installer registers its own
//! (`src/npx-cli/commands/install.ts`): a marketplace directory, a copy in
//! the plugin cache, entries in `plugins/known_marketplaces.json` and
//! `plugins/installed_plugins.json`, and `enabledPlugins` in
//! `settings.json`. Only files under the given directory are touched; other
//! keys in those JSON files are kept as they are.

use std::path::{Path, PathBuf};

use cmr_core::paths::DataDir;
use serde_json::{json, Map, Value};

/// Marketplace and plugin name; the plugin's key is `cmr@cmr`.
pub const NAME: &str = "cmr";
const KEY: &str = "cmr@cmr";

const PLUGIN_JSON: &str = include_str!("../plugin/.claude-plugin/plugin.json");
const HOOKS_JSON: &str = include_str!("../plugin/hooks/hooks.json");
const MCP_JSON: &str = include_str!("../plugin/.mcp.json");
const SKILL_MEM_SEARCH: &str = include_str!("../plugin/skills/mem-search/SKILL.md");
const README: &str = include_str!("../plugin/README.md");

fn err<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

/// POSIX shell quoting for one argument.
fn sh_quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-+:@".contains(c))
    {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// The plugin files, as (path in the plugin, contents). `exe` replaces
/// `cmr`; `data_dir` adds `--data-dir` to every command.
pub fn plugin_files(exe: &str, data_dir: Option<&Path>) -> Result<Vec<(String, String)>, String> {
    let mut prefix = vec![sh_quote(exe)];
    let mut args: Vec<Value> = Vec::new();
    if let Some(d) = data_dir {
        let d = d.display().to_string();
        prefix.push("--data-dir".into());
        prefix.push(sh_quote(&d));
        args.push(json!("--data-dir"));
        args.push(json!(d));
    }
    let prefix = prefix.join(" ");

    let mut hooks: Value = serde_json::from_str(HOOKS_JSON).map_err(err)?;
    if let Some(events) = hooks.get_mut("hooks").and_then(Value::as_object_mut) {
        for groups in events.values_mut() {
            for group in groups.as_array_mut().into_iter().flatten() {
                for h in group
                    .get_mut("hooks")
                    .and_then(Value::as_array_mut)
                    .into_iter()
                    .flatten()
                {
                    if let Some(cmd) = h.get("command").and_then(Value::as_str) {
                        let rest = cmd.strip_prefix("cmr ").unwrap_or(cmd);
                        h["command"] = json!(format!("{prefix} {rest}"));
                    }
                }
            }
        }
    }
    let mut mcp: Value = serde_json::from_str(MCP_JSON).map_err(err)?;
    if let Some(server) = mcp.pointer_mut("/mcpServers/cmr") {
        server["command"] = json!(exe);
        let mut a = args.clone();
        a.push(json!("mcp"));
        server["args"] = Value::Array(a);
    }
    Ok(vec![
        (".claude-plugin/plugin.json".into(), PLUGIN_JSON.into()),
        (
            "hooks/hooks.json".into(),
            serde_json::to_string_pretty(&hooks).map_err(err)? + "\n",
        ),
        (
            ".mcp.json".into(),
            serde_json::to_string_pretty(&mcp).map_err(err)? + "\n",
        ),
        ("skills/mem-search/SKILL.md".into(), SKILL_MEM_SEARCH.into()),
        ("README.md".into(), README.into()),
    ])
}

fn marketplace_json() -> String {
    let v = json!({
        "name": NAME,
        "owner": {"name": "cmr (installed by `cmr install`)"},
        "plugins": [{
            "name": NAME,
            "version": cmr_core::VERSION,
            "source": "./plugin",
            "description": "Memory across Claude Code sessions, self-hosted and free."
        }]
    });
    serde_json::to_string_pretty(&v).unwrap_or_default() + "\n"
}

/// Reads a JSON object file; a missing file is an empty object. A file that
/// is not a JSON object is an error: it is never overwritten.
fn read_object(path: &Path) -> Result<Map<String, Value>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) if text.trim().is_empty() => Ok(Map::new()),
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(Value::Object(m)) => Ok(m),
            _ => Err(format!(
                "{} is not a JSON object; fix or move it, nothing was changed",
                path.display()
            )),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Map::new()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Writes through a temporary file and a rename.
fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(err)?;
    }
    let tmp = path.with_extension(format!("cmr-tmp-{}", std::process::id()));
    std::fs::write(&tmp, text).map_err(err)?;
    std::fs::rename(&tmp, path).map_err(err)
}

fn write_object(path: &Path, m: Map<String, Value>) -> Result<(), String> {
    write_atomic(
        path,
        &(serde_json::to_string_pretty(&Value::Object(m)).map_err(err)? + "\n"),
    )
}

struct Paths {
    marketplace: PathBuf,
    cache_root: PathBuf,
    cache: PathBuf,
    known: PathBuf,
    installed: PathBuf,
    settings: PathBuf,
}

fn paths(config_dir: &Path) -> Paths {
    let plugins = config_dir.join("plugins");
    Paths {
        marketplace: plugins.join("marketplaces").join(NAME),
        cache_root: plugins.join("cache").join(NAME),
        cache: plugins
            .join("cache")
            .join(NAME)
            .join(NAME)
            .join(cmr_core::VERSION),
        known: plugins.join("known_marketplaces.json"),
        installed: plugins.join("installed_plugins.json"),
        settings: config_dir.join("settings.json"),
    }
}

fn now_iso() -> String {
    crate::commands::iso_utc(cmr_storage::now_ms())
}

fn absolute(p: &Path) -> Result<PathBuf, String> {
    if p.is_absolute() {
        Ok(p.to_path_buf())
    } else {
        Ok(std::env::current_dir().map_err(err)?.join(p))
    }
}

/// Writes the plugin into `config_dir` (or prints it with `print`).
/// `explicit_data_dir` is true when `--data-dir` was given; that directory
/// (or `$CMR_DATA_DIR`) is then written into the hook commands.
pub fn install(
    data: &DataDir,
    explicit_data_dir: bool,
    config_dir: &Path,
    print: bool,
) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(err)?;
    let exe = exe.canonicalize().unwrap_or(exe);
    let pinned = explicit_data_dir || std::env::var_os("CMR_DATA_DIR").is_some();
    let data_dir = if pinned {
        Some(absolute(data.root())?)
    } else {
        None
    };
    let files = plugin_files(&exe.display().to_string(), data_dir.as_deref())?;
    if print {
        for (path, text) in &files {
            println!("==> plugin/{path} <==\n{text}");
        }
        return Ok(());
    }
    let config_dir = absolute(config_dir)?;
    let p = paths(&config_dir);
    // Read every JSON file first: a broken one stops the install before
    // anything is written.
    let mut known = read_object(&p.known)?;
    let mut installed = read_object(&p.installed)?;
    let mut settings = read_object(&p.settings)?;

    for root in [p.marketplace.join("plugin"), p.cache.clone()] {
        if root.exists() {
            std::fs::remove_dir_all(&root).map_err(err)?;
        }
        for (rel, text) in &files {
            write_atomic(&root.join(rel), text)?;
        }
    }
    write_atomic(
        &p.marketplace.join(".claude-plugin/marketplace.json"),
        &marketplace_json(),
    )?;

    let now = now_iso();
    known.insert(
        NAME.into(),
        json!({
            "source": {"source": "directory", "path": p.marketplace.display().to_string()},
            "installLocation": p.marketplace.display().to_string(),
            "lastUpdated": now,
        }),
    );
    installed.entry("version").or_insert(json!(2));
    let plugins = installed
        .entry("plugins")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or("installed_plugins.json: \"plugins\" is not an object")?;
    plugins.insert(
        KEY.into(),
        json!([{
            "scope": "user",
            "installPath": p.cache.display().to_string(),
            "version": cmr_core::VERSION,
            "installedAt": now,
            "lastUpdated": now,
        }]),
    );
    let enabled = settings
        .entry("enabledPlugins")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or("settings.json: \"enabledPlugins\" is not an object")?;
    enabled.insert(KEY.into(), json!(true));

    write_object(&p.known, known)?;
    write_object(&p.installed, installed)?;
    write_object(&p.settings, settings)?;

    println!("installed the cmr plugin into {}", config_dir.display());
    println!("  hooks and MCP server run {}", exe.display());
    if let Some(d) = &data_dir {
        println!("  memory is kept in {}", d.display());
    } else {
        println!("  memory is kept in {}", data.root().display());
    }
    println!("Restart Claude Code to load it. `cmr doctor` checks the set-up.");
    Ok(())
}

/// Removes what `install` wrote. Memory stays unless `purge`.
pub fn uninstall(data: DataDir, config_dir: &Path, purge: bool) -> Result<(), String> {
    let config_dir = absolute(config_dir)?;
    let p = paths(&config_dir);
    let mut known = read_object(&p.known)?;
    let mut installed = read_object(&p.installed)?;
    let mut settings = read_object(&p.settings)?;
    let mut removed = Vec::new();

    for dir in [&p.marketplace, &p.cache_root] {
        if dir.exists() {
            std::fs::remove_dir_all(dir).map_err(err)?;
            removed.push(dir.display().to_string());
        }
    }
    if known.remove(NAME).is_some() {
        write_object(&p.known, known)?;
        removed.push(format!("{} entry in {}", NAME, p.known.display()));
    }
    if let Some(plugins) = installed.get_mut("plugins").and_then(Value::as_object_mut) {
        if plugins.remove(KEY).is_some() {
            write_object(&p.installed, installed)?;
            removed.push(format!("{KEY} in {}", p.installed.display()));
        }
    }
    if let Some(enabled) = settings
        .get_mut("enabledPlugins")
        .and_then(Value::as_object_mut)
    {
        if enabled.remove(KEY).is_some() {
            write_object(&p.settings, settings)?;
            removed.push(format!("{KEY} in {}", p.settings.display()));
        }
    }
    if removed.is_empty() {
        println!("cmr was not installed in {}", config_dir.display());
    } else {
        println!("removed:");
        for r in &removed {
            println!("  {r}");
        }
    }
    if purge {
        purge_data(&data)?;
    } else {
        println!(
            "memory kept in {} (`cmr uninstall --purge` deletes it)",
            data.root().display()
        );
    }
    Ok(())
}

/// Stops the worker and deletes the data directory, but only one that
/// looks like cmr's.
fn purge_data(data: &DataDir) -> Result<(), String> {
    let root = data.root();
    if !root.exists() {
        println!("no data directory at {}", root.display());
        return Ok(());
    }
    let ours = ["memory.db", "config.toml", "token", "worker.lock"]
        .iter()
        .any(|f| root.join(f).exists());
    if !ours {
        return Err(format!(
            "{} does not look like a cmr data directory; not deleting it",
            root.display()
        ));
    }
    if cmr_core::runtime::worker_is_running(data) {
        let cfg = cmr_core::Config::load(data)
            .map(|(c, _)| c)
            .unwrap_or_default();
        let token = cmr_core::runtime::local_token(data, &cfg);
        if let (Some(info), Ok(token)) = (cmr_core::runtime::WorkerInfo::read(data), token) {
            let _ = cmr_core::runtime::http_request(
                &info.connect_host(),
                info.port,
                "POST",
                "/api/admin/shutdown",
                Some(&token),
                None,
                std::time::Duration::from_secs(2),
            );
        }
        for _ in 0..150 {
            if !cmr_core::runtime::worker_is_running(data) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        if cmr_core::runtime::worker_is_running(data) {
            return Err("the worker did not stop; run `cmr worker stop` and try again".into());
        }
    }
    std::fs::remove_dir_all(root).map_err(err)?;
    println!("deleted {}", root.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting() {
        assert_eq!(sh_quote("/usr/local/bin/cmr"), "/usr/local/bin/cmr");
        assert_eq!(sh_quote("/Users/a b/cmr"), "'/Users/a b/cmr'");
        assert_eq!(sh_quote("it's"), "'it'\\''s'");
    }

    #[test]
    fn the_template_is_what_install_writes_for_cmr_on_path() {
        let files = plugin_files("cmr", None).unwrap();
        let hooks: Value = serde_json::from_str(&files[1].1).unwrap();
        let template: Value = serde_json::from_str(HOOKS_JSON).unwrap();
        assert_eq!(hooks, template);
        let mcp: Value = serde_json::from_str(&files[2].1).unwrap();
        assert_eq!(mcp, serde_json::from_str::<Value>(MCP_JSON).unwrap());
    }

    #[test]
    fn commands_use_the_binary_and_data_dir() {
        let files = plugin_files("/opt/my tools/cmr", Some(Path::new("/srv/mem"))).unwrap();
        let hooks: Value = serde_json::from_str(&files[1].1).unwrap();
        assert_eq!(
            hooks["hooks"]["SessionStart"][0]["hooks"][0]["command"],
            "'/opt/my tools/cmr' --data-dir /srv/mem hook claude-code SessionStart"
        );
        let mcp: Value = serde_json::from_str(&files[2].1).unwrap();
        assert_eq!(mcp["mcpServers"]["cmr"]["command"], "/opt/my tools/cmr");
        assert_eq!(
            mcp["mcpServers"]["cmr"]["args"],
            json!(["--data-dir", "/srv/mem", "mcp"])
        );
    }
}
