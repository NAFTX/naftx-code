//! The agents NAFTX can drive over ACP, each through an adapter shipped beside
//! `naftxd`.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AgentKind {
    Claude,
    Codex,
}

impl AgentKind {
    pub const ALL: [Self; 2] = [Self::Claude, Self::Codex];

    /// The stored and listed name, which is also the agent's program name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == value)
    }

    /// The name shown to people.
    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::Codex => "Codex",
        }
    }

    /// What to tell someone whose agent is not signed in. NAFTX never signs in
    /// on their behalf.
    pub(super) fn sign_in(self) -> &'static str {
        match self {
            Self::Claude => {
                "Claude is not signed in. Run `claude auth login` in a terminal, \
                 then start Claude again."
            }
            Self::Codex => {
                "Codex is not signed in. Run `codex login` in a terminal, \
                 then start Codex again."
            }
        }
    }
}

impl fmt::Display for AgentKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip() {
        for kind in AgentKind::ALL {
            assert_eq!(AgentKind::parse(kind.as_str()), Some(kind));
        }
        assert_eq!(AgentKind::parse("other"), None);
    }
}
