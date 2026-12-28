use std::path::Path;
use std::time::Duration;

use futures_util::StreamExt;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::models::*;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PromptFile {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub uri: String,
    #[serde(default)]
    pub data: String,
    pub mime: String,
    pub source: PromptFileSource,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mention: Option<PromptMention>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum PromptFileSource {
    Inline,
    Uri { uri: String },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PromptMention {
    pub start: i64,
    pub end: i64,
    pub text: String,
}

impl PromptFile {
    pub fn path(
        uri: impl Into<String>,
        name: Option<String>,
        mime: impl Into<String>,
        description: Option<String>,
    ) -> Self {
        let uri = uri.into();
        Self {
            uri: uri.clone(),
            data: String::new(),
            mime: mime.into(),
            source: PromptFileSource::Uri { uri },
            name,
            description,
            mention: None,
        }
    }

    pub fn from_path(
        path: impl AsRef<std::path::Path>,
        name: Option<String>,
        mime: impl Into<String>,
        description: Option<String>,
    ) -> Option<Self> {
        let uri = url::Url::from_file_path(path.as_ref()).ok()?.to_string();
        Some(Self::path(uri, name, mime, description))
    }

    pub fn inline(
        data: String,
        mime: impl Into<String>,
        name: Option<String>,
        description: Option<String>,
    ) -> Self {
        let mime = mime.into();
        Self {
            uri: format!("data:{mime};base64,{data}"),
            data,
            mime,
            source: PromptFileSource::Inline,
            name,
            description,
            mention: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ClientConfig {
    pub base_url: Url,
    pub username: String,
    pub password: Option<String>,
    pub directory: Option<String>,
}

impl ClientConfig {
    pub fn new(base_url: impl AsRef<str>) -> Result<Self, ApiError> {
        let base_url = Url::parse(base_url.as_ref())
            .map_err(|e| ApiError::Config(format!("invalid server url: {e}")))?;
        if !matches!(base_url.scheme(), "http" | "https") {
            return Err(ApiError::Config("server url must use http or https".into()));
        }
        if !base_url.username().is_empty() || base_url.password().is_some() {
            return Err(ApiError::Config(
                "server url must not contain credentials".into(),
            ));
        }
        if base_url.scheme() == "http" && !is_loopback_host(&base_url) {
            return Err(ApiError::Config(
                "https is required for non-loopback server urls".into(),
            ));
        }
        Ok(Self::from_url(base_url))
    }

    pub fn from_url(base_url: Url) -> Self {
        Self {
            base_url,
            username: "opencode".into(),
            password: None,
            directory: None,
        }
    }

    pub fn with_password(mut self, password: impl Into<String>) -> Self {
        self.password = Some(password.into());
        self
    }

    pub fn with_directory(mut self, directory: impl Into<String>) -> Self {
        self.directory = Some(directory.into());
        self
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("request failed: {0}")]
    Http(#[from] reqwest::Error),
    #[error("server returned {status}: {message}")]
    Status { status: u16, message: String },
    #[error("could not decode response: {0}")]
    Decode(String),
    #[error("invalid configuration: {0}")]
    Config(String),
    #[error("{0}")]
    Other(String),
}

impl ApiError {
    pub fn is_unauthorized(&self) -> bool {
        matches!(self, ApiError::Status { status: 401, .. })
    }

    pub fn is_retryable(&self) -> bool {
        match self {
            ApiError::Status { status, .. } => matches!(status, 502 | 503),
            ApiError::Http(error) => error.is_connect() || error.is_timeout() || error.is_request(),
            _ => false,
        }
    }
}

fn is_loopback_host(url: &Url) -> bool {
    if url
        .host_str()
        .is_some_and(|host| host.eq_ignore_ascii_case("localhost"))
    {
        return true;
    }
    url.host()
        .and_then(|host| match host {
            url::Host::Ipv4(address) => Some(std::net::IpAddr::V4(address)),
            url::Host::Ipv6(address) => Some(std::net::IpAddr::V6(address)),
            url::Host::Domain(_) => None,
        })
        .is_some_and(|address| address.is_loopback())
}

#[derive(Clone)]
pub struct Client {
    base: Url,
    username: String,
    password: Option<String>,
    directory: Option<String>,
    http: reqwest::Client,
    stream: reqwest::Client,
}

impl Client {
    pub fn new(config: ClientConfig) -> Result<Self, ApiError> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(6))
            .timeout(Duration::from_secs(90))
            .user_agent(concat!("rchamber/", env!("CARGO_PKG_VERSION")))
            .build()?;
        let stream = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(6))
            .user_agent(concat!("rchamber/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self {
            base: config.base_url,
            username: config.username,
            password: config.password,
            directory: config.directory,
            http,
            stream,
        })
    }

    pub fn base_url(&self) -> &Url {
        &self.base
    }

    pub fn directory(&self) -> Option<&str> {
        self.directory.as_deref()
    }

    pub fn set_directory(&mut self, directory: Option<String>) {
        self.directory = directory;
    }

    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        let url = format!(
            "{}/{}",
            self.base.as_str().trim_end_matches('/'),
            path.trim_start_matches('/')
        );
        let mut req = self.http.request(method, url);
        if let Some(password) = &self.password {
            req = req.basic_auth(&self.username, Some(password));
        }
        if let Some(dir) = &self.directory {
            req = req.header("x-opencode-directory", dir);
        }
        req
    }

    async fn send<T: DeserializeOwned>(&self, req: reqwest::RequestBuilder) -> Result<T, ApiError> {
        let response = req.send().await?;
        let status = response.status();
        let body = response.text().await?;
        if !status.is_success() {
            return Err(parse_error(status.as_u16(), &body));
        }
        serde_json::from_str(&body)
            .map_err(|e| ApiError::Decode(format!("{e}: {}", truncate(&body, 400))))
    }

    async fn send_optional(&self, req: reqwest::RequestBuilder) -> Result<Option<Value>, ApiError> {
        let response = req.send().await?;
        let status = response.status();
        let body = response.text().await?;
        if !status.is_success() {
            return Err(parse_error(status.as_u16(), &body));
        }
        decode_optional_body(&body)
    }

    async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, ApiError> {
        self.send(self.request(reqwest::Method::GET, path)).await
    }

    async fn get_query<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<T, ApiError> {
        self.send(self.request(reqwest::Method::GET, path).query(query))
            .await
    }

    async fn post<B: Serialize, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T, ApiError> {
        self.send(self.request(reqwest::Method::POST, path).json(body))
            .await
    }

    async fn post_optional<B: Serialize>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<Option<Value>, ApiError> {
        self.send_optional(self.request(reqwest::Method::POST, path).json(body))
            .await
    }

    async fn patch_optional<B: Serialize>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<Option<Value>, ApiError> {
        self.send_optional(self.request(reqwest::Method::PATCH, path).json(body))
            .await
    }

    async fn delete(&self, path: &str) -> Result<(), ApiError> {
        let response = self.request(reqwest::Method::DELETE, path).send().await?;
        let status = response.status();
        if status.is_success() {
            return Ok(());
        }
        let body = response.text().await.unwrap_or_default();
        Err(parse_error(status.as_u16(), &body))
    }

    pub async fn info(&self) -> Result<ServerInfo, ApiError> {
        if let Ok(info) = self.get::<ServerInfo>("/api/info").await {
            return Ok(info);
        }
        // Newer OpenCode servers no longer expose /api/info. Their health
        // endpoint carries the version, which is all the UI needs.
        let health: HealthInfo = self.get("/global/health").await?;
        Ok(ServerInfo {
            version: health.version,
            pid: 0,
            hostname: None,
            urls: Vec::new(),
            paths: Default::default(),
            capabilities: None,
        })
    }

    fn session_query(&self, limit: u32) -> Vec<(&'static str, String)> {
        let mut query = vec![
            ("limit", limit.to_string()),
            ("order", "desc".to_string()),
            ("parentID", "null".to_string()),
            ("archived", "false".to_string()),
        ];
        if let Some(directory) = &self.directory {
            query.push(("directory", directory.clone()));
        }
        query
    }

    pub async fn list_sessions(&self, limit: u32) -> Result<Vec<Session>, ApiError> {
        let query = self.session_query(limit);
        let response: SessionList = self.get_query("/api/session", &query).await?;
        Ok(response.data)
    }

    pub async fn list_sessions_directory(
        &self,
        directory: &str,
        limit: u32,
    ) -> Result<SessionPage, ApiError> {
        let mut client = self.clone();
        client.set_directory(Some(directory.to_string()));
        client
            .get_query(
                "/api/session",
                &[
                    ("limit", limit.to_string()),
                    ("order", "desc".into()),
                    ("directory", directory.to_string()),
                ],
            )
            .await
    }

    pub async fn get_session(&self, id: &str) -> Result<Session, ApiError> {
        let envelope: Data<Session> = self.get(&format!("/api/session/{id}")).await?;
        Ok(envelope.data)
    }

    pub async fn create_session(
        &self,
        directory: &str,
        title: Option<&str>,
        agent: Option<&str>,
        model: Option<&ModelRef>,
        permissions: Option<&Value>,
    ) -> Result<Session, ApiError> {
        #[derive(Serialize)]
        struct Body<'a> {
            title: Option<&'a str>,
            agent: Option<&'a str>,
            model: Option<&'a ModelRef>,
            #[serde(skip_serializing_if = "Option::is_none")]
            permissions: Option<&'a Value>,
            location: LocationRef,
        }
        let envelope: Data<Session> = self
            .post(
                "/api/session",
                &Body {
                    title,
                    agent,
                    model,
                    permissions,
                    location: LocationRef {
                        directory: directory.to_string(),
                    },
                },
            )
            .await?;
        Ok(envelope.data)
    }

    pub async fn rename_session(&self, id: &str, title: &str) -> Result<(), ApiError> {
        #[derive(Serialize)]
        struct Body<'a> {
            title: &'a str,
        }
        self.patch_optional(&format!("/api/session/{id}"), &Body { title })
            .await?;
        Ok(())
    }

    pub async fn archive_session(&self, id: &str, archived: bool) -> Result<(), ApiError> {
        #[derive(Serialize)]
        struct Body {
            archived: bool,
        }
        self.patch_optional(&format!("/api/session/{id}"), &Body { archived })
            .await?;
        Ok(())
    }

    pub async fn update_session_metadata(&self, id: &str, metadata: Value) -> Result<(), ApiError> {
        #[derive(Serialize)]
        struct Body {
            metadata: Value,
        }
        self.patch_optional(&format!("/api/session/{id}"), &Body { metadata })
            .await?;
        Ok(())
    }

    pub async fn view_session(&self, id: &str, idle: f64) -> Result<(), ApiError> {
        #[derive(Serialize)]
        struct Body {
            idle: f64,
        }
        self.post_optional(&format!("/api/session/{id}/view"), &Body { idle })
            .await?;
        Ok(())
    }

    pub async fn move_session(&self, id: &str, directory: &str) -> Result<(), ApiError> {
        #[derive(Serialize)]
        struct Body<'a> {
            directory: &'a str,
        }
        self.post_optional(&format!("/api/session/{id}/move"), &Body { directory })
            .await?;
        Ok(())
    }

    pub async fn update_session_permissions(
        &self,
        id: &str,
        permissions: &Value,
    ) -> Result<(), ApiError> {
        #[derive(Serialize)]
        struct Body<'a> {
            permissions: &'a Value,
        }
        self.patch_optional(&format!("/api/session/{id}"), &Body { permissions })
            .await?;
        Ok(())
    }

    pub async fn delete_session(&self, id: &str) -> Result<(), ApiError> {
        self.delete(&format!("/api/session/{id}")).await
    }

    /// Creates a child session carrying this session's history up to (but not
    /// including) the message `before`. Passing `None` copies the full history.
    pub async fn fork_session(
        &self,
        session: &str,
        before: Option<&str>,
    ) -> Result<Session, ApiError> {
        #[derive(Serialize)]
        struct Body<'a> {
            before: Option<&'a str>,
        }
        let envelope: Data<Session> = self
            .post(&format!("/api/session/{session}/fork"), &Body { before })
            .await?;
        Ok(envelope.data)
    }

    /// Stages a reversible revert boundary before `message_id`. When `files`
    /// is true the server also applies the file snapshot at that boundary.
    pub async fn revert_stage(
        &self,
        session: &str,
        message_id: &str,
        files: bool,
    ) -> Result<Value, ApiError> {
        #[derive(Serialize)]
        struct Body<'a> {
            #[serde(rename = "messageID")]
            message_id: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            files: Option<bool>,
        }
        let envelope: Data<Value> = self
            .post(
                &format!("/api/session/{session}/revert/stage"),
                &Body {
                    message_id,
                    files: files.then_some(true),
                },
            )
            .await?;
        Ok(envelope.data)
    }

    pub async fn revert_commit(&self, session: &str) -> Result<(), ApiError> {
        self.send_optional(self.request(
            reqwest::Method::POST,
            &format!("/api/session/{session}/revert/commit"),
        ))
        .await?;
        Ok(())
    }

    pub async fn revert_clear(&self, session: &str) -> Result<(), ApiError> {
        self.delete(&format!("/api/session/{session}/revert")).await
    }

    pub async fn list_messages(&self, session: &str, limit: u32) -> Result<Vec<Message>, ApiError> {
        Ok(self.messages_page(session, limit).await?.data)
    }

    pub async fn messages_page(&self, session: &str, limit: u32) -> Result<MessageList, ApiError> {
        let mut page: MessageList = self
            .get_query(
                &format!("/api/session/{session}/message"),
                &[("limit", limit.to_string()), ("order", "desc".into())],
            )
            .await?;
        page.data.reverse();
        Ok(page)
    }

    pub async fn list_messages_before(
        &self,
        session: &str,
        limit: u32,
        cursor: &str,
    ) -> Result<(Vec<Message>, Option<String>), ApiError> {
        let mut response: MessageList = self
            .get_query(
                &format!("/api/session/{session}/message"),
                &[("limit", limit.to_string()), ("cursor", cursor.to_string())],
            )
            .await?;
        response.data.reverse();
        Ok((response.data, response.cursor.and_then(|c| c.next)))
    }

    pub async fn prompt(&self, session: &str, text: &str) -> Result<Value, ApiError> {
        self.prompt_full(session, text, &[], None).await
    }

    pub async fn prompt_full(
        &self,
        session: &str,
        text: &str,
        files: &[PromptFile],
        delivery: Option<&str>,
    ) -> Result<Value, ApiError> {
        #[derive(Serialize)]
        struct Body<'a> {
            text: &'a str,
            #[serde(skip_serializing_if = "Vec::is_empty")]
            files: Vec<&'a PromptFile>,
            #[serde(skip_serializing_if = "Option::is_none")]
            delivery: Option<&'a str>,
        }
        self.post(
            &format!("/api/session/{session}/prompt"),
            &Body {
                text,
                files: files.iter().collect(),
                delivery,
            },
        )
        .await
    }

    pub async fn prompt_with_id(
        &self,
        session: &str,
        id: &str,
        text: &str,
    ) -> Result<Value, ApiError> {
        #[derive(Serialize)]
        struct Body<'a> {
            id: &'a str,
            text: &'a str,
        }
        self.post(
            &format!("/api/session/{session}/prompt"),
            &Body { id, text },
        )
        .await
    }

    pub async fn context_usage(&self, session: &str) -> Result<Value, ApiError> {
        let envelope: Data<Value> = self
            .get(&format!("/api/experimental/session/{session}/context/usage"))
            .await?;
        Ok(envelope.data)
    }

    pub async fn shell(&self, session: &str, command: &str) -> Result<(), ApiError> {
        #[derive(Serialize)]
        struct Body<'a> {
            command: &'a str,
        }
        self.post_optional(
            &format!("/api/session/{session}/shell"),
            &Body { command },
        )
        .await?;
        Ok(())
    }

    pub async fn background_session(&self, session: &str) -> Result<(), ApiError> {
        self.send_optional(self.request(
            reqwest::Method::POST,
            &format!("/api/session/{session}/background"),
        ))
        .await?;
        Ok(())
    }

    pub async fn interrupt(&self, session: &str) -> Result<(), ApiError> {
        self.send_optional(self.request(
            reqwest::Method::POST,
            &format!("/api/session/{session}/interrupt"),
        ))
        .await?;
        Ok(())
    }

    pub async fn switch_model(&self, session: &str, model: &ModelRef) -> Result<(), ApiError> {
        #[derive(Serialize)]
        struct Body<'a> {
            model: &'a ModelRef,
        }
        self.post_optional(&format!("/api/session/{session}/model"), &Body { model })
            .await?;
        Ok(())
    }

    pub async fn switch_agent(&self, session: &str, agent: &str) -> Result<(), ApiError> {
        #[derive(Serialize)]
        struct Body<'a> {
            agent: &'a str,
        }
        self.post_optional(&format!("/api/session/{session}/agent"), &Body { agent })
            .await?;
        Ok(())
    }

    pub async fn reply_permission(
        &self,
        session: &str,
        request: &str,
        decision: &str,
        message: Option<&str>,
    ) -> Result<(), ApiError> {
        #[derive(Serialize)]
        struct Body<'a> {
            decision: &'a str,
            message: Option<&'a str>,
        }
        self.post_optional(
            &format!("/api/session/{session}/permission/{request}/reply"),
            &Body { decision, message },
        )
        .await?;
        Ok(())
    }

    pub async fn pending_permissions(
        &self,
        session: &str,
    ) -> Result<Vec<PermissionRequest>, ApiError> {
        let envelope: Data<Vec<PermissionRequest>> = self
            .get(&format!("/api/session/{session}/permission"))
            .await?;
        Ok(envelope.data)
    }

    pub async fn pending_forms(
        &self,
        session: &str,
    ) -> Result<Vec<crate::models::FormRequest>, ApiError> {
        let envelope: Data<Vec<crate::models::FormRequest>> =
            self.get(&format!("/api/session/{session}/form")).await?;
        Ok(envelope.data)
    }

    pub async fn reply_form(
        &self,
        session: &str,
        form: &str,
        answer: &Value,
    ) -> Result<(), ApiError> {
        #[derive(Serialize)]
        struct Body<'a> {
            answer: &'a Value,
        }
        self.post_optional(
            &format!("/api/session/{session}/form/{form}/reply"),
            &Body { answer },
        )
        .await?;
        Ok(())
    }

    pub async fn cancel_form(
        &self,
        session: &str,
        form: &str,
        message: Option<&str>,
    ) -> Result<(), ApiError> {
        let mut request = self.request(
            reqwest::Method::DELETE,
            &format!("/api/session/{session}/form/{form}"),
        );
        if let Some(message) = message.filter(|text| !text.trim().is_empty()) {
            request = request.query(&[("message", message)]);
        }
        let response = request.send().await?;
        let status = response.status();
        if status.is_success() {
            return Ok(());
        }
        let body = response.text().await.unwrap_or_default();
        Err(parse_error(status.as_u16(), &body))
    }

    pub async fn inbox(&self, session: &str) -> Result<Vec<Value>, ApiError> {
        let envelope: Data<Vec<Value>> = self.get(&format!("/api/session/{session}/inbox")).await?;
        Ok(envelope.data)
    }

    pub async fn cancel_inbox(&self, session: &str, inbox: &str) -> Result<(), ApiError> {
        self.delete(&format!("/api/session/{session}/inbox/{inbox}"))
            .await
    }

    pub async fn set_inbox_delivery(
        &self,
        session: &str,
        inbox: &str,
        delivery: &str,
    ) -> Result<(), ApiError> {
        #[derive(Serialize)]
        struct Body<'a> {
            delivery: &'a str,
        }
        self.patch_optional(
            &format!("/api/session/{session}/inbox/{inbox}"),
            &Body { delivery },
        )
        .await?;
        Ok(())
    }

    pub async fn models(&self) -> Result<Vec<Model>, ApiError> {
        let envelope: Data<Vec<Model>> = self.get("/api/model").await?;
        Ok(envelope.data)
    }

    pub async fn providers(&self) -> Result<Vec<Provider>, ApiError> {
        let envelope: Data<Vec<Provider>> = self.get("/api/provider").await?;
        Ok(envelope.data)
    }

    pub async fn agents(&self) -> Result<Vec<Agent>, ApiError> {
        let envelope: Data<Vec<Agent>> = self.get("/api/agent").await?;
        Ok(envelope.data)
    }

    pub async fn commands(&self) -> Result<Vec<Command>, ApiError> {
        let envelope: Data<Vec<Command>> = self.get("/api/command").await?;
        Ok(envelope.data)
    }

    pub async fn skills(&self) -> Result<Vec<Skill>, ApiError> {
        let envelope: Data<Vec<Skill>> = self.get("/api/skill").await?;
        Ok(envelope.data)
    }

    pub async fn mcp_servers(&self) -> Result<Vec<McpServer>, ApiError> {
        match self.get::<Data<Vec<McpServer>>>("/api/mcp").await {
            Ok(envelope) => Ok(envelope.data),
            // Newer servers no longer expose the MCP listing route and answer
            // with the web UI page. Treat that as an empty list.
            Err(error) if missing_route(&error) => Ok(Vec::new()),
            Err(error) => Err(error),
        }
    }

    pub async fn projects(&self) -> Result<Vec<Project>, ApiError> {
        match self.get::<Vec<Project>>("/api/project").await {
            Ok(projects) => Ok(projects),
            // The route is absent on newer servers; the local project registry
            // does not depend on it.
            Err(error) if missing_route(&error) => Ok(Vec::new()),
            Err(error) => Err(error),
        }
    }

    pub async fn vcs_info(&self) -> Result<VcsInfo, ApiError> {
        let envelope: Data<VcsInfo> = self.get("/api/vcs").await?;
        Ok(envelope.data)
    }

    pub async fn vcs_status(&self) -> Result<Vec<VcsFileStatus>, ApiError> {
        let envelope: Data<Vec<VcsFileStatus>> = self.get("/api/vcs/status").await?;
        Ok(envelope.data)
    }

    pub async fn vcs_diff(&self, mode: &str) -> Result<Vec<FileDiff>, ApiError> {
        let envelope: Data<Vec<FileDiff>> = self
            .get_query("/api/vcs/diff", &[("mode", mode.to_string())])
            .await?;
        Ok(envelope.data)
    }

    pub async fn session_diff(&self, session: &str) -> Result<Vec<FileDiff>, ApiError> {
        let envelope: Data<Vec<FileDiff>> =
            self.get(&format!("/api/session/{session}/diff")).await?;
        Ok(envelope.data)
    }

    pub async fn fs_list(&self, path: &str) -> Result<Vec<FileEntry>, ApiError> {
        let envelope: Data<Vec<FileEntry>> = self
            .get_query("/api/fs/list", &[("path", path.to_string())])
            .await?;
        Ok(envelope.data)
    }

    pub async fn fs_find(&self, query: &str, limit: u32) -> Result<Vec<FileEntry>, ApiError> {
        let envelope: Data<Vec<FileEntry>> = self
            .get_query(
                "/api/fs/find",
                &[("query", query.to_string()), ("limit", limit.to_string())],
            )
            .await?;
        Ok(envelope.data)
    }

    pub async fn fs_read(&self, path: &str) -> Result<Vec<u8>, ApiError> {
        let encoded = path
            .split('/')
            .map(urlencoding)
            .collect::<Vec<_>>()
            .join("/");
        let response = self
            .request(reqwest::Method::GET, &format!("/api/fs/read/{encoded}"))
            .send()
            .await?;
        if !response.status().is_success() {
            let status = response.status().as_u16();
            let body = response.text().await.unwrap_or_default();
            return Err(parse_error(status, &body));
        }
        Ok(response.bytes().await?.to_vec())
    }

    pub fn subscribe(&self, types: Option<Vec<String>>) -> Subscription {
        let client = self.clone();
        let cancel = CancellationToken::new();
        let (tx, rx) = mpsc::unbounded_channel();
        let token = cancel.clone();
        tokio::spawn(async move {
            let mut attempt: u32 = 0;
            loop {
                if token.is_cancelled() {
                    break;
                }
                match client.event_stream(&types, &tx, &token).await {
                    Ok(()) => {
                        attempt = 0;
                    }
                    Err(err) => {
                        if token.is_cancelled() {
                            break;
                        }
                        let _ = tx.send(RawEvent::disconnected(err.to_string()));
                        attempt = attempt.saturating_add(1);
                        let delay = Duration::from_millis((250u64 << attempt.min(5)).min(8_000));
                        tokio::select! {
                            _ = token.cancelled() => break,
                            _ = tokio::time::sleep(delay) => {}
                        }
                        continue;
                    }
                }
            }
        });
        Subscription { rx, cancel }
    }

    async fn event_stream(
        &self,
        types: &Option<Vec<String>>,
        tx: &mpsc::UnboundedSender<RawEvent>,
        cancel: &CancellationToken,
    ) -> Result<(), ApiError> {
        let mut req = self
            .stream
            .request(reqwest::Method::GET, self.url("/api/event"))
            .header("accept", "text/event-stream")
            .header("accept-encoding", "identity");
        if let Some(password) = &self.password {
            req = req.basic_auth(&self.username, Some(password));
        }
        if let Some(dir) = &self.directory {
            req = req.header("x-opencode-directory", dir);
        }
        if let Some(types) = types
            && !types.is_empty()
        {
            req = req.query(&[("types", types.join(","))]);
        }
        let response = req.send().await?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(parse_error(status.as_u16(), &body));
        }
        let _ = tx.send(RawEvent::connected());
        let mut stream = response.bytes_stream();
        let mut parser = SseParser::default();
        loop {
            tokio::select! {
                _ = cancel.cancelled() => return Ok(()),
                chunk = tokio::time::timeout(Duration::from_secs(45), stream.next()) => {
                    match chunk {
                        Err(_) => return Err(ApiError::Other("event stream went idle".into())),
                        Ok(Some(Ok(bytes))) => {
                            for frame in parser.push(&bytes) {
                                if let Some(event) = RawEvent::parse(&frame)
                                    && tx.send(event).is_err() {
                                        return Ok(());
                                    }
                            }
                        }
                        Ok(Some(Err(err))) => return Err(ApiError::Http(err)),
                        Ok(None) => return Ok(()),
                    }
                }
            }
        }
    }

    fn url(&self, path: &str) -> String {
        format!(
            "{}/{}",
            self.base.as_str().trim_end_matches('/'),
            path.trim_start_matches('/')
        )
    }

    pub async fn health(&self) -> bool {
        self.info().await.is_ok()
    }
}

fn urlencoding(segment: &str) -> String {
    let mut out = String::new();
    for byte in segment.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn truncate(text: &str, max: usize) -> &str {
    match text.char_indices().nth(max) {
        Some((idx, _)) => &text[..idx],
        None => text,
    }
}

fn decode_optional_body(body: &str) -> Result<Option<Value>, ApiError> {
    if body.trim().is_empty() {
        return Ok(None);
    }
    serde_json::from_str(body)
        .map(Some)
        .map_err(|e| ApiError::Decode(format!("{e}: {}", truncate(body, 400))))
}

fn missing_route(error: &ApiError) -> bool {
    match error {
        ApiError::Status { status: 404, .. } => true,
        ApiError::Decode(message) => message.contains("<!doctype html>"),
        _ => false,
    }
}

fn parse_error(status: u16, body: &str) -> ApiError {
    #[derive(Deserialize)]
    struct Tagged {
        #[serde(rename = "_tag")]
        tag: Option<String>,
        message: Option<String>,
    }
    if let Ok(tagged) = serde_json::from_str::<Tagged>(body) {
        let message = tagged
            .message
            .or(tagged.tag)
            .unwrap_or_else(|| format!("HTTP {status}"));
        return ApiError::Status { status, message };
    }
    ApiError::Status {
        status,
        message: truncate(body, 300).to_string(),
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct SessionList {
    #[serde(default)]
    pub data: Vec<Session>,
    pub cursor: Option<Value>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Data<T> {
    data: T,
}

#[derive(Clone, Debug, Deserialize)]
struct HealthInfo {
    #[serde(default)]
    version: String,
}

#[derive(Clone, Debug)]
pub struct RawEvent {
    pub id: String,
    pub kind: String,
    pub data: Value,
    pub location: Option<LocationRef>,
    pub system: Option<SystemEvent>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemEvent {
    Connected,
    Disconnected,
}

impl RawEvent {
    pub fn connected() -> Self {
        Self {
            id: String::new(),
            kind: "transport.connected".into(),
            data: Value::Null,
            location: None,
            system: Some(SystemEvent::Connected),
        }
    }

    pub fn disconnected(reason: String) -> Self {
        Self {
            id: String::new(),
            kind: "transport.disconnected".into(),
            data: Value::String(reason),
            location: None,
            system: Some(SystemEvent::Disconnected),
        }
    }

    fn parse(frame: &str) -> Option<Self> {
        #[derive(Deserialize)]
        struct Wire {
            #[serde(default)]
            id: String,
            #[serde(rename = "type")]
            kind: String,
            #[serde(default)]
            data: Value,
            location: Option<LocationRef>,
        }
        let wire: Wire = serde_json::from_str(frame).ok()?;
        Some(Self {
            id: wire.id,
            kind: wire.kind,
            data: wire.data,
            location: wire.location,
            system: None,
        })
    }
}

pub struct Subscription {
    pub rx: mpsc::UnboundedReceiver<RawEvent>,
    pub cancel: CancellationToken,
}

impl Subscription {
    pub fn stop(&self) {
        self.cancel.cancel();
    }
}

#[derive(Default)]
pub struct SseParser {
    buffer: Vec<u8>,
}

impl SseParser {
    pub fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        self.buffer.extend_from_slice(chunk);
        let mut frames = Vec::new();
        while let Some((idx, separator)) = find_separator(&self.buffer) {
            let block = self.buffer[..idx].to_vec();
            self.buffer.drain(..idx + separator);
            let text = String::from_utf8_lossy(&block);
            let mut data = String::new();
            for line in text.lines() {
                if let Some(value) = line.strip_prefix("data:") {
                    if !data.is_empty() {
                        data.push('\n');
                    }
                    data.push_str(value.trim_start());
                }
            }
            if !data.is_empty() {
                frames.push(data);
            }
        }
        frames
    }
}

fn find_separator(buffer: &[u8]) -> Option<(usize, usize)> {
    for idx in 0..buffer.len() {
        if buffer[idx] == b'\n' && idx + 1 < buffer.len() && buffer[idx + 1] == b'\n' {
            return Some((idx, 2));
        }
        if buffer[idx] == b'\r'
            && idx + 3 < buffer.len()
            && buffer[idx + 1] == b'\n'
            && buffer[idx + 2] == b'\r'
            && buffer[idx + 3] == b'\n'
        {
            return Some((idx, 4));
        }
    }
    None
}

pub fn directory_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_optional_body_accepts_empty_valid_and_rejects_malformed() {
        assert!(matches!(decode_optional_body(""), Ok(None)));
        assert!(matches!(decode_optional_body(" \n\t"), Ok(None)));
        assert_eq!(
            decode_optional_body(r#"{"ok":true}"#).unwrap(),
            Some(serde_json::json!({"ok": true}))
        );
        assert!(decode_optional_body("not json").is_err());
    }

    #[test]
    fn session_page_decodes_cursor_and_defaults() {
        let page: SessionPage =
            serde_json::from_str(r#"{"data":[],"cursor":{"previous":null,"next":"abc"}}"#).unwrap();
        assert!(page.data.is_empty());
        assert_eq!(page.cursor.previous, None);
        assert_eq!(page.cursor.next.as_deref(), Some("abc"));

        let empty: SessionPage = serde_json::from_str("{}").unwrap();
        assert!(empty.data.is_empty());
        assert!(empty.cursor.next.is_none());
    }

    #[test]
    fn client_config_requires_https_outside_loopback_and_no_userinfo() {
        assert!(ClientConfig::new("http://127.0.0.1:1234").is_ok());
        assert!(ClientConfig::new("http://localhost:1234").is_ok());
        assert!(ClientConfig::new("https://example.com").is_ok());
        assert!(ClientConfig::new("http://example.com").is_err());
        assert!(ClientConfig::new("https://user:token@example.com").is_err());
        assert!(ClientConfig::new("ftp://example.com").is_err());
    }

    #[test]
    fn prompt_files_from_paths_carry_a_file_uri() {
        let path = std::env::temp_dir().join("rchamber prompt a b.md");
        let file =
            PromptFile::from_path(&path, Some("Guide".into()), "text/markdown", None).unwrap();
        let value = serde_json::to_value(&file).unwrap();
        assert_eq!(value["source"]["type"], "uri");
        let uri = value["source"]["uri"].as_str().unwrap();
        assert!(uri.starts_with("file://"));
        assert!(uri.contains("a%20b.md"));
        assert!(uri.contains("rchamber%20prompt%20a%20b.md"));
        let parsed = url::Url::parse(uri).unwrap();
        assert_eq!(parsed.to_file_path().unwrap(), path);
    }

    /// Minimal one-shot HTTP server: captures the raw request and answers with
    /// the given status and JSON body. Returns the base URL and a handle that
    /// yields the captured request line, headers and body.
    async fn mock_server(
        status: u16,
        body: &'static str,
    ) -> (String, tokio::task::JoinHandle<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = Vec::new();
            let mut chunk = [0u8; 4096];
            let header_end = loop {
                let read = socket.read(&mut chunk).await.unwrap();
                if read == 0 {
                    break buffer.len();
                }
                buffer.extend_from_slice(&chunk[..read]);
                if let Some(index) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                    break index + 4;
                }
            };
            let headers = String::from_utf8_lossy(&buffer[..header_end]).to_string();
            let length = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    if name.eq_ignore_ascii_case("content-length") {
                        value.trim().parse::<usize>().ok()
                    } else {
                        None
                    }
                })
                .unwrap_or(0);
            while buffer.len() < header_end + length {
                let read = socket.read(&mut chunk).await.unwrap();
                if read == 0 {
                    break;
                }
                buffer.extend_from_slice(&chunk[..read]);
            }
            let request = String::from_utf8_lossy(&buffer).to_string();
            let reason = if status == 200 { "OK" } else { "Status" };
            let response = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(response.as_bytes()).await;
            request
        });
        (format!("http://{}", address), handle)
    }

    fn client_for(base: &str) -> Client {
        Client::new(ClientConfig::new(base).unwrap()).unwrap()
    }

    #[tokio::test]
    async fn reply_permission_sends_decision_and_optional_message() {
        let (base, server) = mock_server(204, "").await;
        let client = client_for(&base);
        client
            .reply_permission("ses_1", "perm_2", "reject", Some("Use the formatter first"))
            .await
            .unwrap();
        let request = server.await.unwrap();
        let (head, body) = request.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("POST /api/session/ses_1/permission/perm_2/reply "));
        let body: Value = serde_json::from_str(body).unwrap();
        assert_eq!(body["decision"], "reject");
        assert_eq!(body["message"], "Use the formatter first");
    }

    #[tokio::test]
    async fn fork_session_posts_boundary_and_decodes_child_session() {
        let (base, server) = mock_server(
            200,
            r#"{"data":{"id":"ses_child","parentID":"ses_1","projectID":"p1","time":{"created":5,"updated":6}}}"#,
        )
        .await;
        let client = client_for(&base);
        let child = client.fork_session("ses_1", Some("msg_7")).await.unwrap();
        assert_eq!(child.id, "ses_child");
        assert_eq!(child.parent_id.as_deref(), Some("ses_1"));
        let request = server.await.unwrap();
        let (head, body) = request.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("POST /api/session/ses_1/fork "));
        let body: Value = serde_json::from_str(body).unwrap();
        assert_eq!(body["before"], "msg_7");
    }

    #[tokio::test]
    async fn fork_session_omits_before_when_copying_full_history() {
        let (base, server) = mock_server(
            200,
            r#"{"data":{"id":"ses_child","projectID":"p1","time":{"created":5,"updated":6}}}"#,
        )
        .await;
        let client = client_for(&base);
        let child = client.fork_session("ses_1", None).await.unwrap();
        assert_eq!(child.id, "ses_child");
        let request = server.await.unwrap();
        let (_, body) = request.split_once("\r\n\r\n").unwrap();
        let body: Value = serde_json::from_str(body).unwrap();
        assert!(body["before"].is_null());
    }

    #[tokio::test]
    async fn revert_stage_posts_message_and_files_flag() {
        let (base, server) = mock_server(200, r#"{"data":{"messageID":"msg_3","files":[]}}"#).await;
        let client = client_for(&base);
        let staged = client.revert_stage("ses_1", "msg_3", true).await.unwrap();
        assert_eq!(staged["messageID"], "msg_3");
        let request = server.await.unwrap();
        let (head, body) = request.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("POST /api/session/ses_1/revert/stage "));
        let body: Value = serde_json::from_str(body).unwrap();
        assert_eq!(body["messageID"], "msg_3");
        assert_eq!(body["files"], true);
    }

    #[tokio::test]
    async fn revert_commit_and_clear_use_expected_routes() {
        let (base, server) = mock_server(204, "").await;
        let client = client_for(&base);
        client.revert_commit("ses_1").await.unwrap();
        let request = server.await.unwrap();
        assert!(request.starts_with("POST /api/session/ses_1/revert/commit "));

        let (base, server) = mock_server(204, "").await;
        let client = client_for(&base);
        client.revert_clear("ses_1").await.unwrap();
        let request = server.await.unwrap();
        assert!(request.starts_with("DELETE /api/session/ses_1/revert "));
    }
}
