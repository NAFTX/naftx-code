//! The desktop app is a renderer: all state and secrets belong to `naftxd`.

use std::process::Command;

#[test]
fn renderer_does_not_link_daemon_internals() {
    let output = Command::new(env!("CARGO"))
        .args(["tree", "--package", "naftx-desktop", "--edges", "normal"])
        .args(["--prefix", "none", "--format", "{p}", "--locked"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("could not run cargo tree");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let tree = String::from_utf8_lossy(&output.stdout);
    let linked: Vec<&str> = tree
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .collect();
    assert!(linked.contains(&"naftx-protocol"), "unexpected output");
    for forbidden in ["naftx-core", "git2", "portable-pty", "rusqlite", "keyring"] {
        assert!(
            !linked.contains(&forbidden),
            "naftx-desktop must not depend on {forbidden}"
        );
    }
}
