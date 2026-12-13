## 0.1.1 (2026-12-13)

### Features

#### Remember each thread's permission mode

A thread keeps Supervised, Auto-accept edits or Full access, with Plan as a separate toggle, and a running agent cannot raise its own mode. New threads start in Full access unless you set another global or per-project default; existing threads stay Supervised.

### Fixes

#### Run Codex through the installed CLI

Install Codex on PATH and run `codex login`. NAFTX now uses the native app-server for turns, approvals, model selection and session resume.
