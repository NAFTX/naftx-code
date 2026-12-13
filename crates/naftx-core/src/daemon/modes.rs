//! The permission modes a person chooses: for a thread, for a project's new
//! threads and for all others.

use std::path::Path;
use std::sync::PoisonError;

use super::{Engine, EngineEvent};
use crate::agent::{AgentSettings, ModePreset, PLAN_MODE, PermissionMode};
use crate::config::{self, Config};
use crate::db::ThreadRecord;
use crate::{Result, trust};

/// What a project's new threads start in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectMode {
    /// The canonical project root the override is kept for.
    pub project_path: String,
    /// The project's own choice, if it has one.
    pub permission_mode: Option<PermissionMode>,
    /// The project's choice, or else the global default.
    pub effective: PermissionMode,
}

impl Engine {
    /// Sets the mode new threads start in where their project has no choice of
    /// its own.
    pub fn set_default_permission_mode(&self, mode: PermissionMode) -> Result<Config> {
        let updated = {
            let mut config = self.config_lock();
            let updated = Config {
                permission_mode: mode,
                ..config.clone()
            };
            updated.save(&self.home.join(config::FILE_NAME))?;
            *config = updated.clone();
            updated
        };
        self.emit(EngineEvent::SettingsChanged(updated.clone()));
        Ok(updated)
    }

    pub fn project_permission_mode(&self, path: &Path) -> Result<ProjectMode> {
        let root = self.resolve_project_root(path)?;
        let chosen = self.db.project_mode(&trust::normalize_path_key(&root))?;
        Ok(ProjectMode {
            project_path: root.display().to_string(),
            permission_mode: chosen,
            effective: chosen.unwrap_or_else(|| self.config().permission_mode),
        })
    }

    /// Sets, or with `None` removes, a project's mode for new threads.
    pub fn set_project_permission_mode(
        &self,
        path: &Path,
        mode: Option<PermissionMode>,
    ) -> Result<ProjectMode> {
        let root = self.resolve_project_root(path)?;
        self.db
            .set_project_mode(&trust::normalize_path_key(&root), mode)?;
        self.project_permission_mode(&root)
    }

    /// Changes a thread's permission mode, whether it is planning, or both.
    /// A running agent follows; one that does not offer the choice asks before
    /// acting instead.
    pub fn set_thread_mode(
        &self,
        thread_id: &str,
        permission_mode: Option<PermissionMode>,
        plan: Option<bool>,
    ) -> Result<ThreadRecord> {
        let lock = self.thread_lock(thread_id);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let thread = self.db.thread(thread_id)?;
        let permission_mode = permission_mode.unwrap_or(thread.permission_mode);
        let plan = plan.unwrap_or(thread.plan);
        if let Some((agent, info, false)) = self.agents.running(thread_id) {
            let chosen = permission_mode.mode_id(agent);
            self.agents.set_permission_mode_id(&info.id, chosen)?;
            let settings = self.agents.state(&info.id)?.settings;
            let wanted = if plan { PLAN_MODE } else { chosen };
            let target = settings
                .modes
                .iter()
                .find(|mode| mode.id == wanted)
                .or_else(|| {
                    settings
                        .modes
                        .iter()
                        .find(|mode| mode.preset == Some(ModePreset::Supervised))
                });
            if let Some(target) = target
                && settings.mode.as_ref() != Some(&target.id)
            {
                self.agents.set_mode(&info.id, &target.id)?;
            }
        }
        self.keep_thread_mode(thread_id, permission_mode, plan)
    }

    fn keep_thread_mode(
        &self,
        thread_id: &str,
        permission_mode: PermissionMode,
        plan: bool,
    ) -> Result<ThreadRecord> {
        let changed = self.db.set_thread_mode(thread_id, permission_mode, plan)?;
        let thread = self.db.thread(thread_id)?;
        if changed {
            self.emit(EngineEvent::ThreadUpdated(thread.clone()));
        }
        Ok(thread)
    }

    /// Switches an agent session to one of the modes its agent offers, as a
    /// client asked. A permission mode or planning becomes the thread's choice;
    /// any other mode lasts only as long as the session.
    pub fn set_agent_mode(&self, session_id: &str, mode: &str) -> Result<AgentSettings> {
        let (thread_id, _, _) = self.agents.identify(session_id)?;
        let lock = self.thread_lock(&thread_id);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let settings = self.agents.set_mode(session_id, mode)?;
        let Some(preset) = ModePreset::of(mode).filter(|_| settings.mode.as_deref() == Some(mode))
        else {
            return Ok(settings);
        };
        match PermissionMode::from_preset(preset) {
            Some(chosen) => {
                self.agents.set_permission_mode_id(session_id, mode)?;
                self.keep_thread_mode(&thread_id, chosen, false)?;
            }
            None => {
                let thread = self.db.thread(&thread_id)?;
                self.keep_thread_mode(&thread_id, thread.permission_mode, true)?;
            }
        }
        Ok(settings)
    }
}
