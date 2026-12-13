# Security Policy

## Reporting a vulnerability

Please report vulnerabilities privately through GitHub: open the repository's
**Security** tab and choose **Report a vulnerability**. Do not open a public
issue or pull request for a security problem.

Include the affected version or commit, your platform, steps to reproduce, and
the impact you observed. Remove real tokens, keys and private code from reports.

## Supported versions

NAFTX Code is pre-release. Only the latest commit on `main` receives fixes.

## Security invariants

A change that breaks any of these is a security bug.

| Invariant | Where it is enforced | Test coverage |
| --- | --- | --- |
| Diagnostics are off by default. Nothing is sent unless the user opted in, `DO_NOT_TRACK` is not `1`, and an endpoint was compiled in. | `naftx-core/src/telemetry.rs` | `naftx-core/tests/telemetry.rs` |
| Diagnostic identifiers are random, local, and rotate daily. No other tool's files are read to build them. | `naftx-core/src/telemetry.rs` | same |
| Deleting a thread, message, device or trusted project runs a real `DELETE` and `VACUUM`. There are no soft-delete flags. | `naftx-core/src/db.rs` | byte-level tests in `db.rs` |
| `naftxd` listens on `127.0.0.1` only. No option binds another address. | `naftx-protocol/src/server/mod.rs` | `naftx-protocol/tests/daemon.rs` |
| Every API call and event stream needs a token. Pairing codes are single use and expire after five minutes. | `naftx-protocol/src/server/` | `auth.rs`, `tests/daemon.rs` |
| Clients refuse plain HTTP to any non-loopback host. | `naftx-protocol/src/client/url.rs` | same file |
| MCP secrets live in the OS keychain and are placed only in the child's environment. | `naftx-extensions/src/mcp/` | `pool.rs`, `config.rs` |
| An agent runs in the permission mode a client chose for its thread, or the default for new threads, and is not started unless it offers a mode that asks before acting. A mode it does not offer falls back to that one. NAFTX never answers an approval request itself. | `naftx-core/src/agent/`, `naftx-core/src/daemon/modes.rs` | `agent/tests.rs` |
| An agent cannot raise its own permission mode. A move to a more permissive mode that no client asked for is undone and noted in the thread, the agent is stopped if it will not return, and only a client's choice is remembered. | `naftx-core/src/agent/turn.rs` | `agent/tests.rs`, `tests/daemon.rs` |
| Deleting a message stops the thread's agent and ends every session that could be resumed with it, so it is not handed to a later one. | `naftx-core/src/daemon.rs`, `naftx-core/src/db.rs` | `agent/tests.rs` |
| History handed to another session is fenced with a random marker new each time, so stored text cannot pose as the user's new message. | `naftx-core/src/handoff.rs` | same file |
| No agent or terminal session starts in a project until a local client explicitly trusts its canonical source project root. Inspection reads only files inside the project. | `naftx-core/src/trust.rs`, `naftx-core/src/daemon.rs`, `naftx-protocol/src/server/trust.rs` | `trust.rs`, `daemon.rs`, `tests/daemon.rs` |
| NAFTX offers no Claude or Codex sign-in and reads no agent credentials. | `naftx-core/src/agent/process.rs` | none |
| The bundled Claude adapter has a pinned version and checksum. Codex runs via the user-installed `codex app-server` on PATH. | `scripts/fetch-claude-adapter.sh`, `naftx-core/src/agent/process.rs` | none |
| The desktop app does not link storage, git, PTY or keychain code. | crate dependencies | `naftx-desktop/tests/boundaries.rs` |
| `unsafe` is confined to FFI scaffolding and one Windows handle-inheritance call. | crate lint settings | compiler |

## Threat model

**Trusted:** the user account running `naftxd`. Anything that can read the NAFTX
home directory can control the daemon.

**Permission modes** are the user's choice and are remembered per thread:
Supervised (the agent asks before editing files or running commands),
Auto-accept edits, or Full access (it acts without asking). **New threads start
in Full access** unless you change the global default or set one for a project.
Threads created before this was remembered stay Supervised. Plan is a separate
toggle on top of the mode.

**Paired devices** can read and delete threads and messages, create threads for
directories on the host, inspect project trust status, start the built-in agents
in already-trusted projects, type into running terminal sessions, send prompts
to agents, approve their actions and change any thread's permission mode,
including to Full access. **A paired device is equivalent to local control of
the agents: treat pairing one as granting it code execution on the host.**
Paired devices cannot change settings (including the default permission modes),
grant or revoke project trust, pair or revoke devices, stop the daemon, or launch
arbitrary programs directly. Revoke a lost device with `naftx pair revoke <id>`.

**Untrusted:** other hosts on the network, web pages in the user's browser, and
the transport between a remote device and the host. Remote access is expected to
go through a tunnel you control (Tailscale, Cloudflare Tunnel or SSH) that
provides encryption. Connections from a tunnel arrive from loopback, so the
daemon never treats a loopback address as proof of identity.

## Known limitations

- Hard deletion covers NAFTX's database. It cannot erase copies held by
  filesystem snapshots, backups, SSD wear levelling, or an agent's own history.
- Deleting a thread or a message also asks each agent to delete its transcripts
  of that thread. This is best effort: a failure is reported for a thread and
  only logged for a message.
- Asking before acting is the agent's behaviour, not a sandbox. Allow rules in
  your agent settings still apply without asking, as does any lasting permission
  you grant from an approval. In Full access nothing is asked.
- The check on an agent's own mode changes relies on the agent reporting them.
- Starting an agent in a trusted project loads that project's agent settings
  (`.claude/settings.json`, `.mcp.json`, `.codex/`, etc.). Trust is recorded
  per canonical source project root and must be granted locally after inspecting
  project-local configuration; however, subsequent git updates inside an
  already-trusted repository can change those files without re-prompting.
  Revoke trust at any time with `naftx trust revoke <path>`.
- Prompts and the files Claude reads are sent to Anthropic by Claude itself,
  under your own account. Codex sends prompts and context to its configured
  provider. Install Codex on PATH and run `codex login` before using it.
- Codex Supervised uses untrusted-command approval with a workspace-write
  sandbox. Codex can allow safe commands and workspace edits without a prompt.
  Auto-accept edits uses on-request approval. Full access disables the sandbox
  and approval prompts. Plan uses a read-only sandbox while active. NAFTX
  sends the selected policy on start, resume and each new turn. A correction
  to a reported mode change takes effect on the next turn and cannot undo
  actions already taken. NAFTX routes approval requests to the user.
- Deleting a thread keeps its git worktree if it holds uncommitted work, and
  always keeps its `naftx/<id>` branch.
- On Windows, files in the NAFTX home rely on the permissions inherited from the
  user's profile. If `NAFTX_HOME` points elsewhere, secure that directory.
- The mobile web client keeps its session token in browser local storage.
- The plaintext-secret check for `mcp.toml` is a heuristic over `env` entries.
  It cannot detect secrets passed as command arguments. Use `--secret-env`.
- Agent processes run with your user's permissions and environment. A worktree
  isolates changes in git; it is not a sandbox.
