//! Client methods for project trust endpoints.

use super::{Client, Result, check, json, transport};
use crate::{ProjectInspection, TrustProjectRequest, TrustedProject};

impl Client {
    pub fn trusted_projects(&self) -> Result<Vec<TrustedProject>> {
        self.get("/api/projects/trust")
    }

    pub fn inspect_project(&self, path: &str) -> Result<ProjectInspection> {
        let request = self
            .agent
            .get(self.url("/api/projects/trust/inspect"))
            .query("path", path);
        let response = request.header("authorization", self.bearer()).call();
        json(response.map_err(transport)?)
    }

    pub fn trust_project(&self, path: &str) -> Result<TrustedProject> {
        let request = self.agent.put(self.url("/api/projects/trust"));
        let response =
            request
                .header("authorization", self.bearer())
                .send_json(TrustProjectRequest {
                    path: path.to_owned(),
                });
        json(response.map_err(transport)?)
    }

    pub fn revoke_project_trust(&self, path: &str) -> Result<()> {
        let request = self
            .agent
            .delete(self.url("/api/projects/trust"))
            .force_send_body();
        let response =
            request
                .header("authorization", self.bearer())
                .send_json(TrustProjectRequest {
                    path: path.to_owned(),
                });
        check(response.map_err(transport)?).map(drop)
    }
}
