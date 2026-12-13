//! Swift and Kotlin bindings for the NAFTX Code client, in uniffi proc-macro
//! mode.
//!
//! Calls block on network I/O: invoke them off the UI thread. The records mirror
//! `naftx-protocol` so that the wire crate stays free of binding concerns.

mod client;
mod git;
mod records;

pub use client::NaftxClient;
pub use records::{
    AgentSnapshot, ApprovalChoice, ApprovalKind, ApprovalRequest, ChatMessage, DaemonHealth,
    FfiError, HookEntry, MessageRole, PermissionRule, ProjectInspection, ProjectMcpServer,
    RunningSession, SessionKind, SupportedAgent, ThreadRemoval, ThreadSummary, ToolCallState,
    ToolCallSummary, TrustedProject,
};

pub use git::{
    GitBranchStatus, GitCommit, GitDiff, GitDiffHunk, GitDiffLine, GitDiffTarget, GitFileChange,
    GitFileDiff, GitLineKind, GitPullRequest, GitPushResult, GitTurn,
};

uniffi::setup_scaffolding!();
