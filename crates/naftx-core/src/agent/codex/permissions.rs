//! Check server reports against the permissions selected by the client.
//! Only inspect protocol settings, never tool inputs or model-generated text.
use super::super::Shared;
use crate::{CoreError, Result};
use serde_json::Value;
use std::path::Path;

pub(super) fn verify(shared: &Shared, report: &Value, cwd: &Path) -> Result<()> {
    let settings = shared.settings();
    if let Err(err) = check(report, settings.mode.as_deref().unwrap_or("read-only"), cwd) {
        // A running turn may already be outside its sandbox. Reset the visible
        // controls and close the transport before accepting any more work.
        shared.codex_permission_violation(err.to_string());
        return Err(err);
    }
    Ok(())
}

pub(super) fn check(report: &Value, mode: &str, cwd: &Path) -> Result<()> {
    for envelope in [report, &report["thread"], &report["turn"]] {
        for settings in [
            envelope,
            &envelope["threadSettings"],
            &envelope["turnSettings"],
            &envelope["settings"],
        ] {
            if !settings.is_object() {
                continue;
            }
            if let Some(policy) = settings.get("approvalPolicy") {
                let allowed = match policy.as_str() {
                    Some("untrusted") => true,
                    Some("on-request") => matches!(mode, "auto" | "full-access"),
                    Some("never") => mode == "full-access",
                    _ => false,
                };
                if !allowed {
                    return Err(violation("approval policy"));
                }
            }
            if settings
                .get("approvalsReviewer")
                .is_some_and(|v| v != "user")
            {
                return Err(violation("approval reviewer"));
            }
            for key in ["sandbox", "sandboxPolicy"] {
                if let Some(sandbox) = settings.get(key)
                    && !allowed_sandbox(sandbox, mode, cwd)
                {
                    return Err(violation("sandbox"));
                }
            }
        }
    }
    Ok(())
}

fn violation(field: &str) -> CoreError {
    CoreError::Agent(format!(
        "Codex reported an unauthorized {field}. Stopping the session and resetting to supervised permissions."
    ))
}

fn allowed_sandbox(sandbox: &Value, mode: &str, cwd: &Path) -> bool {
    let kind = sandbox.as_str().or_else(|| sandbox["type"].as_str());
    match kind {
        Some("readOnly" | "read-only") => {}
        Some("workspaceWrite" | "workspace-write") if mode != "plan" => {}
        Some("dangerFullAccess" | "danger-full-access") => return mode == "full-access",
        _ => return false,
    }
    if mode == "full-access" {
        return true;
    }
    if sandbox.get("networkAccess").is_some_and(|v| v != false) {
        return false;
    }
    // Writable roots are additional grants, independent of the sandbox name.
    // Accept an explicit restatement of the worktree, never a broader root.
    sandbox.get("writableRoots").is_none_or(|roots| {
        roots.as_array().is_some_and(|paths| {
            paths.iter().all(|p| {
                p.as_str()
                    .is_some_and(|path| Path::new(path) == cwd && mode != "plan")
            })
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn rejects_broader_grants_even_when_the_sandbox_name_is_unchanged() {
        let cwd = Path::new("/work");
        for report in [
            json!({"turn":{"settings":{"approvalPolicy":"never"}}}),
            json!({"threadSettings":{"sandboxPolicy":{"type":"workspaceWrite","networkAccess":true}}}),
            json!({"sandbox":{"type":"workspaceWrite","writableRoots":["/"]}}),
            json!({"approvalsReviewer":"auto_review"}),
            json!({"turnSettings":{"sandbox":"danger-full-access"}}),
        ] {
            assert!(check(&report, "auto", cwd).is_err());
        }
        assert!(
            check(
                &json!({"sandboxPolicy":{"type":"workspaceWrite"}}),
                "plan",
                cwd
            )
            .is_err()
        );
        assert!(check(&json!({"threadSettings":{"approvalPolicy":"untrusted","sandboxPolicy":{"type":"readOnly"}}}),"auto",cwd).is_ok());
    }
}
