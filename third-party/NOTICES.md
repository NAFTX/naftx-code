# Third-party software shipped with NAFTX Code

Release archives include `claude-agent-acp`, the adapter NAFTX Code uses to
talk to Claude. It is placed beside `naftxd` exactly as published.

| Component | License |
| --- | --- |
| [`claude-agent-acp`](https://github.com/agentclientprotocol/claude-agent-acp) | Apache License 2.0, in [`claude-agent-acp/LICENSE`](claude-agent-acp/LICENSE) |
| Anthropic's Claude Agent SDK, built into the adapter | © Anthropic PBC. All rights reserved. Use is subject to the [legal agreements](https://code.claude.com/docs/en/legal-and-compliance) |

The adapter's download also contains a copy of Claude Code. NAFTX Code does not
ship it: it runs the `claude` you installed and signed in to yourself.

The adapter bundles further open source packages and a JavaScript runtime, whose
notices are published with its source.
