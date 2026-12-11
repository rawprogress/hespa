use super::*;

impl SessionManager {
    pub fn list_hosts(&self) -> Result<Vec<HostNode>, ManagerError> {
        Ok(self.store.list_hosts()?)
    }

    pub fn add_host(
        &self,
        name: &str,
        ws_url: &str,
        tailscale_name: Option<&str>,
    ) -> Result<HostNode, ManagerError> {
        let url = ws_url.trim();
        let valid = ["ws://", "wss://"].iter().any(|scheme| {
            url.strip_prefix(scheme)
                .is_some_and(|rest| !rest.is_empty())
        });
        if !valid {
            return Err(ManagerError::Db(DbError::InvalidInput(format!(
                "`{url}` is not a WebSocket URL: use ws://<host>:<port>/ws or wss://<host>/ws"
            ))));
        }
        Ok(self.store.add_host(name, url, tailscale_name)?)
    }

    pub fn remove_host(&self, host_id: Uuid) -> Result<(), ManagerError> {
        Ok(self.store.remove_host(host_id)?)
    }

    // =========================================================================
    // Shared Knowledge Base (`shared/KNOWLEDGE/*.md`)
    // =========================================================================
}

impl SessionManager {
    pub(super) fn resolve_host_endpoint(
        &self,
        host_name: &str,
    ) -> Result<(String, Option<String>), ManagerError> {
        let hosts = self.store.list_hosts()?;
        let host = hosts
            .iter()
            .find(|h| h.name == host_name || h.tailscale_name.as_deref() == Some(host_name))
            .or_else(|| {
                hosts.iter().find(|h| {
                    h.name.eq_ignore_ascii_case(host_name)
                        || h.tailscale_name
                            .as_deref()
                            .is_some_and(|ts| ts.eq_ignore_ascii_case(host_name))
                })
            })
            .ok_or_else(|| {
                ManagerError::Mesh(format!("remote host `{host_name}` is not registered"))
            })?;
        let auth_env = self.store.get_host_auth_env(host.id).ok().flatten();
        let auth_token = crate::mesh::resolve_peer_auth_token(&host.name, auth_env.as_deref());
        Ok((host.ws_url.clone(), auth_token))
    }

    pub async fn list_remote_bots(&self) -> Result<Vec<RemoteHostState>, ManagerError> {
        let hosts = self.store.list_hosts()?;
        let auth_envs = self.store.list_host_auth_envs()?;
        Ok(self.mesh.fetch_all_hosts(&hosts, &auth_envs).await)
    }

    pub async fn send_remote_message(
        &self,
        host_name: &str,
        bot_name: &str,
        text: &str,
    ) -> Result<Uuid, ManagerError> {
        let (ws_url, auth_token) = self.resolve_host_endpoint(host_name)?;
        self.mesh
            .send_remote_message(&ws_url, auth_token.as_deref(), bot_name, text)
            .await
            .map_err(ManagerError::Mesh)
    }

    pub async fn list_remote_sessions(
        &self,
        host_name: &str,
        bot_id: Uuid,
    ) -> Result<Vec<Session>, ManagerError> {
        let (ws_url, auth_token) = self.resolve_host_endpoint(host_name)?;
        self.mesh
            .list_remote_sessions(&ws_url, auth_token.as_deref(), bot_id)
            .await
            .map_err(ManagerError::Mesh)
    }

    pub async fn open_remote_stream(
        &self,
        host_name: &str,
        session_id: Uuid,
        after_seq: i64,
        tail: Option<u32>,
    ) -> Result<(mpsc::Sender<ClientFrame>, mpsc::Receiver<ServerFrame>), ManagerError> {
        let (ws_url, auth_token) = self.resolve_host_endpoint(host_name)?;
        self.mesh
            .open_remote_stream(
                host_name,
                &ws_url,
                auth_token.as_deref(),
                session_id,
                after_seq,
                tail,
            )
            .await
            .map_err(ManagerError::Mesh)
    }

    pub async fn send_remote_frame(
        &self,
        host_name: &str,
        frame: ClientFrame,
    ) -> Result<(), ManagerError> {
        let (ws_url, auth_token) = self.resolve_host_endpoint(host_name)?;
        self.mesh
            .send_remote_frame(&ws_url, auth_token.as_deref(), frame)
            .await
            .map_err(ManagerError::Mesh)
    }

    pub(crate) fn openai_idempotency(&self) -> &crate::openai_api::IdempotencyStore {
        &self.openai_idempotency
    }
}
