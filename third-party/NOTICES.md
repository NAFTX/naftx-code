# Third-party software shipped with NAFTX Code

Release archives include `claude-agent-acp` and `codex-acp`, the adapters NAFTX
Code uses to talk to Claude and Codex. They are placed beside `naftxd` exactly as
published.

| Component | License |
| --- | --- |
| [`claude-agent-acp`](https://github.com/agentclientprotocol/claude-agent-acp) | Apache License 2.0, in [`claude-agent-acp/LICENSE`](claude-agent-acp/LICENSE) |
| [`codex-acp`](https://github.com/zed-industries/codex-acp) (with OpenAI Codex built in) | Apache License 2.0, in [`codex-acp/LICENSE`](codex-acp/LICENSE); Codex is © OpenAI, Apache License 2.0 |
| Anthropic's Claude Agent SDK, built into the adapter | © Anthropic PBC. All rights reserved. Use is subject to the [legal agreements](https://code.claude.com/docs/en/legal-and-compliance) |

The Claude adapter's download also contains a copy of Claude Code. NAFTX Code does not
ship it: it runs the `claude` you installed and signed in to yourself.

The Codex adapter reads the sign-in you made with `codex login`; NAFTX Code
never handles it.

The adapters bundle further open source packages and a JavaScript runtime, whose
notices are published with their source.
