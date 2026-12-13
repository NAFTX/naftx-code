//! The widget crate is a renderer: it takes plain data and must not link the
//! daemon's storage, git, terminals, or keychain.

use std::process::Command;

#[test]
fn widgets_do_not_link_daemon_internals() {
    let output = Command::new(env!("CARGO"))
        .args(["tree", "--package", "naftx-widgets", "--edges", "normal"])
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
    assert!(linked.contains(&"gpui"), "unexpected output");
    for forbidden in ["naftx-core", "git2", "portable-pty", "rusqlite", "keyring"] {
        assert!(
            !linked.contains(&forbidden),
            "naftx-widgets must not depend on {forbidden}"
        );
    }
}
