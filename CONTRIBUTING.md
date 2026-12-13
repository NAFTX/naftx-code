# Contributing

## Before opening a pull request

```sh
cargo fmt --check
cargo clippy --workspace -- -D warnings
cargo test --workspace
```

## Running Claude from a source build

`naftxd` looks for the Claude adapter beside itself. Fetch the pinned version
into `target/debug` once, and again after it changes:

```sh
scripts/fetch-claude-adapter.sh                  # or pass target/release
```

You also need Claude Code installed and signed in (`claude auth login`). Set
`NAFTX_CLAUDE_ADAPTER` or `CLAUDE_CODE_EXECUTABLE` to use other copies. Tests
use a scripted agent and need neither.

## Running Codex from a source build

Install the Codex CLI on PATH and sign in with `codex login`. The daemon
launches `codex app-server` over stdio in the trusted project's worktree.
The driver targets the [v2 schema from Codex 0.177.4](https://github.com/openai/codex/tree/rust-v0.177.4/codex-rs/app-server-protocol/schema/json).
Tests use a scripted server and require no Codex installation or account.

## Change files

A release happens only when there is a change file to release. If your pull
request changes something users will notice, add a Markdown file such as
`.changeset/pair-over-tailscale.md`:

```markdown
---
default: patch
---

# Pairing works over Tailscale

Optional detail for the changelog.
```

Use `major`, `minor` or `patch`. While the version is `0.x`, `major` raises the
minor number and both `minor` and `patch` raise the patch number. With
[Knope](https://knope.tech) installed, `knope document-change` writes the file
for you.

Refactors, tests, CI and documentation usually need no change file. Commit
messages never affect versions.

[changeset-bot](https://github.com/apps/changeset-bot) comments on each pull
request to say whether it includes a change file. The package name is always
`default`; a file naming anything else is silently ignored. `package.json` and
`.changeset/config.json` exist only for the bot.

## How a release happens

1. A pull request with a change file is merged into `main`.
2. The **Release PR** workflow opens or updates a pull request from the
   `changeset-release/main` branch. It bumps the version, updates `CHANGELOG.md`
   and deletes the change files. Later changes accumulate in the same pull
   request.
3. To run its checks, choose **Approve workflows to run** on that pull request.
4. Merging it runs the **Release** workflow, which builds Linux, macOS and
   Windows binaries, tags the merge commit and publishes a GitHub release.

Nothing is published until step 4. Do not push to the release branch; it is
overwritten. If a release run fails, use **Re-run failed jobs** and delete any
draft release it left behind first.

## When CI runs

| Event | What runs |
| --- | --- |
| Pull request against `main` | Format, then Linux, macOS and Windows |
| Draft pull request | Nothing until marked ready for review |
| Only Markdown, `LICENSE` or `.changeset/` changed | Change detection only |
| Push to `main` changing `Cargo.lock` or the toolchain | The same checks, which also refreshes build caches |
| Any other push | Nothing |

Every pull request ends with a **CI passed** check. It is the one to require in
branch protection: it reports even when the build jobs are skipped. Use **Run
workflow** on the CI workflow to check a branch by hand.

## Repository setting

Under **Settings → Actions → General**, enable **Allow GitHub Actions to create
and approve pull requests**. Without it the Release PR workflow cannot open its
pull request.
