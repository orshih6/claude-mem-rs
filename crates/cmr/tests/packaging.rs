//! Checks on the packaging files that no other test reads.

use std::path::PathBuf;

fn repo_file(name: &str) -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(name);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// The worker speaks plain HTTP, so docker-compose must not publish it on
/// every host interface: each published port names a host address, and
/// the default is loopback.
#[test]
fn compose_publishes_the_worker_on_loopback_by_default() {
    let compose = repo_file("docker-compose.yml");
    let mut ports = Vec::new();
    let mut in_ports = false;
    for line in compose.lines() {
        let t = line.trim();
        if t.starts_with('#') {
            continue;
        }
        if t == "ports:" {
            in_ports = true;
            continue;
        }
        if in_ports {
            if let Some(entry) = t.strip_prefix("- ") {
                ports.push(entry.trim_matches('"').to_string());
                continue;
            }
            in_ports = false;
        }
    }
    assert!(!ports.is_empty(), "no ports found in docker-compose.yml");
    for p in &ports {
        // host:host_port:container_port, with a loopback default.
        assert_eq!(p.matches(':').count(), 3, "{p} has no host address");
        assert!(
            p.starts_with("${CMR_BIND:-127.0.0.1}:"),
            "{p} is not bound to 127.0.0.1 by default"
        );
    }
    // The README's docker run example binds loopback too.
    let readme = repo_file("README.md");
    assert!(readme.contains("-p 127.0.0.1:37777:37777"));
    assert!(!readme.contains("-p 37777:37777"));
}
