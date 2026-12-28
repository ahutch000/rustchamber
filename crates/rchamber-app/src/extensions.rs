use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

use rchamber_ext::{
    ExtensionStorage, HostBridge, HostCall, HostContext, HostEffect, InstallSource,
    InstalledExtension, ProcessSpawn, Registry, Widget, WorkerEvent, WorkerHandle, WorkerRequest,
    spawn_process, spawn_thread,
};
use serde_json::Value as Json;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::action::BackendEvent;

#[derive(Clone, Debug)]
pub struct MentionRow {
    pub extension_id: String,
    pub extension_name: String,
    pub label: String,
    pub detail: String,
    pub text: String,
}

#[derive(Debug)]
pub enum BridgeMessage {
    Call {
        extension_id: String,
        call: HostCall,
        reply: Sender<Result<Json, String>>,
    },
    Effect {
        extension_id: String,
        effect: HostEffect,
    },
}

struct ExtensionBridge {
    id: String,
    tx: UnboundedSender<BridgeMessage>,
    storage: RefCell<ExtensionStorage>,
    path: PathBuf,
    cancel: Arc<AtomicBool>,
}

struct WatchState {
    fingerprint: u64,
    pending: Option<u64>,
}

impl ExtensionBridge {
    fn new(
        id: String,
        tx: UnboundedSender<BridgeMessage>,
        path: PathBuf,
        storage: ExtensionStorage,
        cancel: Arc<AtomicBool>,
    ) -> Self {
        Self {
            id,
            tx,
            storage: RefCell::new(storage),
            path,
            cancel,
        }
    }
}

impl HostBridge for ExtensionBridge {
    fn call(&mut self, call: HostCall) -> Result<Json, String> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err("the extension was disabled".into());
        }
        let (reply, receiver) = channel();
        self.tx
            .send(BridgeMessage::Call {
                extension_id: self.id.clone(),
                call,
                reply,
            })
            .map_err(|_| "the extension host is not running".to_string())?;
        receiver
            .recv_timeout(Duration::from_secs(30))
            .map_err(|_| "the extension host did not answer in time".to_string())?
    }

    fn effect(&mut self, effect: HostEffect) {
        if self.cancel.load(Ordering::Relaxed) {
            return;
        }
        let _ = self.tx.send(BridgeMessage::Effect {
            extension_id: self.id.clone(),
            effect,
        });
    }

    fn storage_get(&self, key: &str) -> Option<Json> {
        self.storage.borrow().get(key).cloned()
    }

    fn storage_set(&mut self, key: &str, value: Json) -> Result<(), String> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err("the extension was disabled".into());
        }
        self.storage
            .borrow_mut()
            .set(key, value)
            .map_err(|error| error.to_string())?;
        self.storage
            .borrow()
            .save(&self.path)
            .map_err(|error| error.to_string())
    }

    fn storage_delete(&mut self, key: &str) -> Result<bool, String> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err("the extension was disabled".into());
        }
        let removed = self.storage.borrow_mut().delete(key);
        if removed {
            self.storage
                .borrow()
                .save(&self.path)
                .map_err(|error| error.to_string())?;
        }
        Ok(removed)
    }

    fn storage_keys(&self) -> Vec<String> {
        self.storage.borrow().keys()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Isolation {
    Process,
    Thread,
}

pub struct ExtensionHost {
    registry: Registry,
    workers: HashMap<String, WorkerHandle>,
    event_tx: UnboundedSender<WorkerEvent>,
    pub events: UnboundedReceiver<WorkerEvent>,
    bridge_tx: UnboundedSender<BridgeMessage>,
    pub bridge_rx: UnboundedReceiver<BridgeMessage>,
    blocks: HashMap<String, Vec<Widget>>,
    pending_blocks: HashSet<String>,
    pending_calls: HashSet<String>,
    failed: HashSet<String>,
    watch: HashMap<String, WatchState>,
    context: HostContext,
    active_project: Option<String>,
    isolation: Isolation,
    worker_command: Option<PathBuf>,
    /// Optional managed allowlist of extension ids; empty list allows none.
    id_allowlist: Option<Vec<String>>,
    /// Whether folder and archive (non-managed) extensions are permitted.
    allow_local: bool,
}

impl ExtensionHost {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self::with_isolation(root, Isolation::Process, std::env::current_exe().ok())
    }

    pub fn in_process(root: impl Into<PathBuf>) -> Self {
        Self::with_isolation(root, Isolation::Thread, None)
    }

    pub fn with_isolation(
        root: impl Into<PathBuf>,
        isolation: Isolation,
        worker_command: Option<PathBuf>,
    ) -> Self {
        let registry = Registry::load(root);
        let (event_tx, events) = unbounded_channel();
        let (bridge_tx, bridge_rx) = unbounded_channel();
        Self {
            registry,
            workers: HashMap::new(),
            event_tx,
            events,
            bridge_tx,
            bridge_rx,
            blocks: HashMap::new(),
            pending_blocks: HashSet::new(),
            pending_calls: HashSet::new(),
            failed: HashSet::new(),
            watch: HashMap::new(),
            context: HostContext::default(),
            active_project: None,
            isolation,
            worker_command,
            id_allowlist: None,
            allow_local: true,
        }
    }

    /// Applies managed extension restrictions. Disallowed extensions are
    /// hidden from the catalog and never start workers.
    pub fn apply_policy(&mut self, id_allowlist: Option<Vec<String>>, allow_local: bool) {
        self.id_allowlist = id_allowlist;
        self.allow_local = allow_local;
        self.ensure_workers();
    }

    pub fn permitted(&self, extension: &InstalledExtension) -> bool {
        if let Some(list) = &self.id_allowlist
            && !list
                .iter()
                .any(|id| id.eq_ignore_ascii_case(extension.manifest.id.trim()))
        {
            return false;
        }
        self.allow_local || extension.source.is_managed()
    }

    pub fn extension_permitted(&self, id: &str) -> bool {
        match self.registry.get(id) {
            Some(extension) => self.permitted(extension),
            None => self.id_allowlist.as_ref().is_none_or(|list| {
                list.iter()
                    .any(|allowed| allowed.eq_ignore_ascii_case(id.trim()))
            }),
        }
    }

    pub fn catalog(&self) -> Vec<InstalledExtension> {
        self.registry
            .list()
            .iter()
            .filter(|extension| self.permitted(extension))
            .cloned()
            .collect()
    }

    pub fn root(&self) -> &Path {
        self.registry.root()
    }

    pub fn active(&self) -> Vec<InstalledExtension> {
        self.registry
            .active()
            .filter(|extension| self.permitted(extension))
            .cloned()
            .collect()
    }

    pub fn set_context(&mut self, context: HostContext) {
        self.context = context;
    }

    /// Project used to resolve project-scoped capability grants.
    pub fn set_active_project(&mut self, project: Option<String>) {
        self.active_project = project;
    }

    pub fn active_project(&self) -> Option<&str> {
        self.active_project.as_deref()
    }

    pub fn is_active(&self, id: &str) -> bool {
        self.registry
            .get(id)
            .is_some_and(|extension| self.permitted(extension) && extension.is_active())
    }

    /// Project-aware capability check: global grants cover every project and
    /// project grants cover only the active project.
    pub fn capability(&self, id: &str, name: &str) -> bool {
        self.registry.get(id).is_some_and(|extension| {
            self.permitted(extension)
                && extension.capability_in(name, self.active_project.as_deref())
        })
    }

    pub fn extension_name(&self, id: &str) -> String {
        self.registry
            .get(id)
            .map(|extension| extension.manifest.name.clone())
            .unwrap_or_else(|| id.to_string())
    }

    pub fn ensure_workers(&mut self) {
        let active: HashMap<String, InstalledExtension> = self
            .registry
            .active()
            .filter(|extension| self.permitted(extension))
            .map(|extension| (extension.manifest.id.clone(), extension.clone()))
            .collect();
        let stale: Vec<String> = self
            .workers
            .keys()
            .filter(|id| !active.contains_key(*id))
            .cloned()
            .collect();
        for id in stale {
            if let Some(worker) = self.workers.remove(&id) {
                worker.stop();
            }
        }
        for (id, extension) in active {
            if self.workers.contains_key(&id) || self.failed.contains(&id) {
                continue;
            }
            let storage_path = extension.storage_path(self.registry.root());
            let cancel = Arc::new(AtomicBool::new(false));
            let worker = self.start_worker(&extension, storage_path, cancel);
            self.workers.insert(id, worker);
        }
    }

    fn start_worker(
        &mut self,
        extension: &InstalledExtension,
        storage_path: PathBuf,
        cancel: Arc<AtomicBool>,
    ) -> WorkerHandle {
        if self.isolation == Isolation::Process
            && let Some(command) = self.worker_command.clone()
        {
            let spawn = ProcessSpawn {
                command,
                manifest: extension.manifest.clone(),
                root: extension.root.clone(),
                grants: extension.worker_grants(),
                storage: storage_path.clone(),
                context: self.context.clone(),
                event_tx: self.event_tx.clone(),
                cancel: cancel.clone(),
            };
            match spawn_process(spawn) {
                Ok(worker) => return worker,
                Err(error) => {
                    tracing::warn!(
                        target: "rchamber_ext",
                        extension = %extension.manifest.id,
                        %error,
                        "could not start the extension process; running in-process instead"
                    );
                    let _ = self.event_tx.send(WorkerEvent::Log {
                        id: extension.manifest.id.clone(),
                        level: "warn".into(),
                        message: format!(
                            "Could not start the extension process ({error}). Running in-process instead."
                        ),
                    });
                }
            }
        }
        let storage = ExtensionStorage::load(&storage_path).unwrap_or_default();
        let bridge = Box::new(ExtensionBridge::new(
            extension.manifest.id.clone(),
            self.bridge_tx.clone(),
            storage_path,
            storage,
            cancel.clone(),
        ));
        spawn_thread(
            extension.manifest.clone(),
            extension.root.clone(),
            extension.worker_grants(),
            bridge,
            self.context.clone(),
            self.event_tx.clone(),
            cancel,
        )
    }

    pub fn shutdown(&mut self) {
        for worker in self.workers.drain() {
            worker.1.stop();
        }
        self.pending_calls.clear();
    }

    pub fn call(&mut self, id: &str, call_id: &str, method: &str, args: Vec<Json>) -> bool {
        let Some(worker) = self.workers.get(id) else {
            return false;
        };
        let key = format!("{id}:{call_id}");
        if matches!(method, "status" | "panel") && !self.pending_calls.insert(key.clone()) {
            return true;
        }
        let sent = worker
            .requests
            .send(WorkerRequest::Call {
                call_id: call_id.to_string(),
                method: method.to_string(),
                args,
                context: self.context.clone(),
            })
            .is_ok();
        if !sent {
            self.pending_calls.remove(&key);
        }
        sent
    }

    pub fn broadcast_event(&mut self, name: &str, payload: Json) {
        let listeners: Vec<String> = self
            .registry
            .active()
            .filter(|extension| {
                extension
                    .manifest
                    .contributes
                    .events
                    .iter()
                    .any(|event| event == name || event == "*")
            })
            .map(|extension| extension.manifest.id.clone())
            .collect();
        for id in listeners {
            self.call(
                &id,
                "event",
                "on_event",
                vec![Json::String(name.to_string()), payload.clone()],
            );
        }
    }

    pub fn request_mentions(&mut self, query: &str) {
        let targets: Vec<String> = self
            .registry
            .active()
            .filter(|extension| extension.manifest.contributes.mentions.is_some())
            .map(|extension| extension.manifest.id.clone())
            .collect();
        for id in targets {
            self.call(
                &id,
                "mentions",
                "mentions",
                vec![Json::String(query.to_string())],
            );
        }
    }

    pub fn request_block(&mut self, name: &str, args: &[String]) -> bool {
        let key = block_key(name, args);
        if self.blocks.contains_key(&key) {
            return true;
        }
        if !self.pending_blocks.insert(key.clone()) {
            return true;
        }
        let Some(extension) = self
            .registry
            .active()
            .filter(|extension| self.permitted(extension))
            .find(|extension| {
                extension
                    .manifest
                    .contributes
                    .blocks
                    .iter()
                    .any(|block| block.name == name)
            })
        else {
            self.pending_blocks.remove(&key);
            return false;
        };
        let id = extension.manifest.id.clone();
        let args_json = serde_json::to_value(args).unwrap_or(Json::Array(Vec::new()));
        if self.call(
            &id,
            &format!("block:{key}"),
            "block",
            vec![Json::String(name.to_string()), args_json],
        ) {
            true
        } else {
            self.pending_blocks.remove(&key);
            false
        }
    }

    pub fn block(&self, name: &str, args: &[String]) -> Option<&[Widget]> {
        self.blocks.get(&block_key(name, args)).map(Vec::as_slice)
    }

    pub fn worker_event(&mut self, event: WorkerEvent) -> Option<BackendEvent> {
        match event {
            WorkerEvent::Ready { .. } => None,
            WorkerEvent::Log { id, level, message } => Some(BackendEvent::ExtensionLog {
                extension_id: id,
                level,
                message,
            }),
            WorkerEvent::Effect { .. } | WorkerEvent::HostCall { .. } => None,
            WorkerEvent::Result {
                call_id,
                id,
                method,
                value,
            } => {
                self.pending_calls.remove(&format!("{id}:{call_id}"));
                if method == "mentions" {
                    let rows = mention_rows(&id, &self.name_of(&id), &value);
                    return Some(BackendEvent::ExtensionMentions {
                        extension_id: id,
                        rows,
                    });
                }
                if let Some(key) = call_id.strip_prefix("block:") {
                    self.pending_blocks.remove(key);
                    let widgets = rchamber_ext::manifest::root_widget(&value).unwrap_or_default();
                    self.blocks.insert(key.to_string(), widgets.clone());
                    return Some(BackendEvent::ExtensionBlock {
                        key: key.to_string(),
                        widgets,
                    });
                }
                if call_id.starts_with("file:") {
                    let widgets = rchamber_ext::manifest::root_widget(&value).unwrap_or_default();
                    self.blocks.insert(call_id.clone(), widgets.clone());
                    return Some(BackendEvent::ExtensionBlock {
                        key: call_id,
                        widgets,
                    });
                }
                Some(BackendEvent::ExtensionResult {
                    call_id,
                    extension_id: id,
                    method,
                    value,
                })
            }
            WorkerEvent::Error {
                call_id,
                id,
                method,
                message,
            } => {
                tracing::warn!(target: "rchamber_ext", extension = %id, %call_id, %method, %message, "extension call failed");
                self.pending_calls.remove(&format!("{id}:{call_id}"));
                if method == "load"
                    || call_id == "load"
                    || message.contains("time limit")
                    || message.contains("timed out")
                {
                    self.failed.insert(id.clone());
                    if let Some(worker) = self.workers.remove(&id) {
                        worker.stop();
                    }
                }
                if let Some(key) = call_id.strip_prefix("block:") {
                    self.pending_blocks.remove(key);
                }
                Some(BackendEvent::ExtensionError {
                    call_id,
                    extension_id: id,
                    method,
                    message,
                })
            }
        }
    }

    pub fn install_path(&mut self, path: &Path) -> Result<InstalledExtension, String> {
        let extension = self
            .registry
            .install_path(path)
            .map_err(|error| error.to_string())?;
        self.ensure_workers();
        Ok(extension)
    }

    pub fn install_zip(&mut self, path: &Path) -> Result<InstalledExtension, String> {
        let extension = self
            .registry
            .install_zip_path(path)
            .map_err(|error| error.to_string())?;
        self.ensure_workers();
        Ok(extension)
    }

    pub fn install_store_zip(
        &mut self,
        path: &Path,
        index: &str,
    ) -> Result<InstalledExtension, String> {
        let extension = self
            .registry
            .install_store_zip_path(path, index)
            .map_err(|error| error.to_string())?;
        self.ensure_workers();
        Ok(extension)
    }

    pub fn update_store_zip(
        &mut self,
        id: &str,
        path: &Path,
        index: &str,
    ) -> Result<InstalledExtension, String> {
        self.failed.remove(id);
        self.clear_extension_calls(id);
        if let Some(worker) = self.workers.remove(id) {
            worker.stop();
        }
        let extension = self
            .registry
            .update_store_zip_path(id, path, index)
            .map_err(|error| error.to_string())?;
        self.watch.remove(id);
        self.blocks
            .retain(|key, _| !key.starts_with(&format!("{id}:")));
        self.ensure_workers();
        Ok(extension)
    }

    /// Replaces the folder-source watch set with active folder extensions and
    /// reloads any whose files stayed changed across two scan intervals.
    pub fn watch_tick(&mut self) -> Vec<(String, Result<(), String>)> {
        let active: Vec<(String, PathBuf)> = self
            .registry
            .active()
            .filter_map(|extension| match &extension.source {
                rchamber_ext::InstallSource::Path { .. } => {
                    Some((extension.manifest.id.clone(), extension.root.clone()))
                }
                _ => None,
            })
            .collect();
        self.watch
            .retain(|id, _| active.iter().any(|(candidate, _)| candidate == id));
        let mut reload = Vec::new();
        for (id, root) in active {
            let Some(fingerprint) = rchamber_ext::folder_fingerprint(&root) else {
                continue;
            };
            match self.watch.get_mut(&id) {
                None => {
                    self.watch.insert(
                        id,
                        WatchState {
                            fingerprint,
                            pending: None,
                        },
                    );
                }
                Some(state) => {
                    if fingerprint == state.fingerprint {
                        state.pending = None;
                    } else if state.pending == Some(fingerprint) {
                        state.fingerprint = fingerprint;
                        state.pending = None;
                        reload.push(id);
                    } else {
                        state.pending = Some(fingerprint);
                    }
                }
            }
        }
        reload
            .into_iter()
            .map(|id| {
                let result = self.reload(&id);
                (id, result)
            })
            .collect()
    }

    pub fn has_watchable(&self) -> bool {
        self.registry
            .active()
            .any(|extension| matches!(extension.source, rchamber_ext::InstallSource::Path { .. }))
    }

    pub fn approve(&mut self, id: &str, grants: Vec<String>) -> Result<(), String> {
        self.registry
            .approve(id, grants)
            .map_err(|error| error.to_string())?;
        self.failed.remove(id);
        self.ensure_workers();
        Ok(())
    }

    /// Grant one capability for the given project, or everywhere when `global`.
    pub fn approve_capability(
        &mut self,
        id: &str,
        capability: &str,
        project: Option<&str>,
        global: bool,
    ) -> Result<(), String> {
        self.registry
            .approve_capability(id, capability, project, global)
            .map_err(|error| error.to_string())?;
        self.failed.remove(id);
        self.ensure_workers();
        Ok(())
    }

    /// Revoke one global or project-scoped grant.
    pub fn revoke_capability(
        &mut self,
        id: &str,
        capability: &str,
        project: Option<&str>,
    ) -> Result<(), String> {
        self.registry
            .revoke_capability(id, capability, project)
            .map_err(|error| error.to_string())?;
        self.ensure_workers();
        Ok(())
    }

    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> Result<(), String> {
        self.registry
            .set_enabled(id, enabled)
            .map_err(|error| error.to_string())?;
        if enabled {
            self.failed.remove(id);
        }
        self.ensure_workers();
        Ok(())
    }

    pub fn remove(&mut self, id: &str) -> Result<(), String> {
        self.failed.remove(id);
        self.watch.remove(id);
        self.clear_extension_calls(id);
        if let Some(worker) = self.workers.remove(id) {
            worker.stop();
        }
        self.registry
            .remove(id)
            .map_err(|error| error.to_string())?;
        self.blocks
            .retain(|key, _| !key.starts_with(&format!("{id}:")));
        self.ensure_workers();
        Ok(())
    }

    pub fn reload(&mut self, id: &str) -> Result<(), String> {
        self.failed.remove(id);
        self.clear_extension_calls(id);
        if let Some(worker) = self.workers.remove(id) {
            worker.stop();
        }
        self.registry
            .reload(id)
            .map_err(|error| error.to_string())?;
        self.ensure_workers();
        Ok(())
    }

    fn clear_extension_calls(&mut self, id: &str) {
        let prefix = format!("{id}:");
        self.pending_calls.retain(|key| !key.starts_with(&prefix));
        let block_prefix = format!("block:{id}:");
        self.pending_blocks
            .retain(|key| !key.starts_with(&prefix) && !key.starts_with(&block_prefix));
    }

    fn name_of(&self, id: &str) -> String {
        self.registry
            .get(id)
            .map(|extension| extension.manifest.name.clone())
            .unwrap_or_else(|| id.to_string())
    }

    pub fn status_extensions(&self) -> Vec<(String, String, u64)> {
        self.registry
            .active()
            .filter_map(|extension| {
                extension
                    .manifest
                    .contributes
                    .status_section
                    .as_ref()
                    .map(|status| {
                        (
                            extension.manifest.id.clone(),
                            status.method.clone(),
                            status.interval,
                        )
                    })
            })
            .collect()
    }
}

fn block_key(name: &str, args: &[String]) -> String {
    format!("{name}:{}", args.join("\u{1f}"))
}

/// Store entries that are newer than an installed managed extension.
pub fn store_updates(
    installed: &[InstalledExtension],
    entries: &[rchamber_ext::StoreEntry],
) -> Vec<(rchamber_ext::StoreEntry, InstalledExtension)> {
    let mut updates: Vec<_> = installed
        .iter()
        .filter(|extension| extension.source.is_managed())
        .filter_map(|extension| {
            entries
                .iter()
                .find(|entry| entry.id == extension.manifest.id)
                .filter(|entry| entry.is_newer_than(&extension.manifest.version))
                .map(|entry| (entry.clone(), extension.clone()))
        })
        .collect();
    updates.sort_by(|a, b| a.0.name.cmp(&b.0.name));
    updates
}

fn mention_rows(extension_id: &str, extension_name: &str, value: &Json) -> Vec<MentionRow> {
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let label = item.get("label")?.as_str()?.to_string();
            let text = item
                .get("text")
                .and_then(Json::as_str)
                .unwrap_or_default()
                .to_string();
            Some(MentionRow {
                extension_id: extension_id.to_string(),
                extension_name: extension_name.to_string(),
                label,
                detail: item
                    .get("detail")
                    .and_then(Json::as_str)
                    .unwrap_or_default()
                    .to_string(),
                text,
            })
        })
        .collect()
}

pub fn install_source_for(path: &Path) -> InstallSource {
    if path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("zip"))
    {
        InstallSource::Zip
    } else {
        InstallSource::Path {
            path: path.to_path_buf(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installs_approves_and_calls_status() {
        let dir = tempfile::tempdir().unwrap();
        let package = dir.path().join("demo");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(
            package.join("rchamber.json"),
            serde_json::json!({
                "id": "demo",
                "name": "Demo",
                "version": "1.0.0",
                "capabilities": ["storage"],
                "contributes": { "statusSection": { "title": "Demo" } }
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            package.join("main.lua"),
            r#"
function on_load()
  host.storage_set("loaded", 1)
end

function status()
  host.storage_set("runs", 1)
  host.toast({ kind = "info", message = "status called" })
  return {
    { kind = "stat", label = "Running", value = "1", tone = "success" },
    { kind = "table", columns = {"a"}, rows = {{"b"}} },
    { kind = "table", columns = {"empty"}, rows = {} }
  }
end
"#,
        )
        .unwrap();
        let root = dir.path().join("registry");
        let mut host = ExtensionHost::in_process(&root);
        host.install_path(&package).unwrap();
        host.approve("demo", vec!["storage".into()]).unwrap();
        host.ensure_workers();
        let ready = host.events.blocking_recv().expect("worker event");
        assert!(matches!(ready, WorkerEvent::Ready { .. }));
        assert!(host.call("demo", "status", "status", Vec::new()));
        let result = host.events.blocking_recv().expect("status result");
        match result {
            WorkerEvent::Result { value, .. } => {
                let widgets = rchamber_ext::manifest::root_widget(&value).unwrap();
                assert_eq!(widgets.len(), 3);
            }
            other => panic!("unexpected event: {other:?}"),
        }
        let effect = host.bridge_rx.blocking_recv().expect("bridge effect");
        assert!(matches!(effect, BridgeMessage::Effect { .. }));
        let storage = ExtensionStorage::load(
            &host
                .registry
                .get("demo")
                .unwrap()
                .storage_path(host.registry.root()),
        )
        .unwrap();
        assert_eq!(storage.get("runs"), Some(&serde_json::json!(1)));
        assert_eq!(storage.get("loaded"), Some(&serde_json::json!(1)));
        host.shutdown();
    }

    #[test]
    fn editing_a_folder_extension_hot_reloads_the_worker() {
        let dir = tempfile::tempdir().unwrap();
        let package = dir.path().join("demo");
        std::fs::create_dir_all(&package).unwrap();
        let manifest = |version: &str| {
            serde_json::json!({
                "id": "demo",
                "name": "Demo",
                "version": version,
                "contributes": { "statusSection": { "title": "Demo" } }
            })
            .to_string()
        };
        std::fs::write(package.join("rchamber.json"), manifest("1.0.0")).unwrap();
        std::fs::write(package.join("main.lua"), "function status() return {} end").unwrap();
        let root = dir.path().join("registry");
        let mut host = ExtensionHost::in_process(&root);
        host.install_path(&package).unwrap();
        host.approve("demo", Vec::new()).unwrap();
        host.ensure_workers();
        assert!(matches!(
            host.events.blocking_recv().expect("ready event"),
            WorkerEvent::Ready { .. }
        ));
        assert!(host.watch_tick().is_empty());

        std::fs::write(package.join("rchamber.json"), manifest("1.1.0")).unwrap();
        std::fs::write(
            package.join("main.lua"),
            "function status() return { { kind = 'text', text = 'edited' } } end",
        )
        .unwrap();
        // First scan records the pending fingerprint; the second stable scan reloads.
        assert!(host.watch_tick().is_empty());
        let reloaded = host.watch_tick();
        assert_eq!(reloaded.len(), 1);
        assert_eq!(reloaded[0].0, "demo");
        assert!(reloaded[0].1.is_ok());
        assert_eq!(host.catalog()[0].manifest.version, "1.1.0");
        assert!(matches!(
            host.events
                .blocking_recv()
                .expect("ready event after reload"),
            WorkerEvent::Ready { .. }
        ));
        host.shutdown();
    }

    #[test]
    fn store_updates_include_only_newer_managed_packages() {
        let manifest = |id: &str, version: &str| rchamber_ext::Manifest {
            api_version: rchamber_ext::API_VERSION,
            id: id.into(),
            name: id.into(),
            version: version.into(),
            description: None,
            icon: None,
            author: None,
            runtime: Default::default(),
            capabilities: Vec::new(),
            contributes: Default::default(),
        };
        let installed = |id: &str, version: &str, managed: bool| InstalledExtension {
            manifest: manifest(id, version),
            root: PathBuf::from("/tmp/package"),
            source: if managed {
                rchamber_ext::InstallSource::Store {
                    index: "https://store.test/index.json".into(),
                }
            } else {
                rchamber_ext::InstallSource::Path {
                    path: PathBuf::from("/tmp/package"),
                }
            },
            enabled: true,
            grants: Vec::new(),
            policy: rchamber_trust::CapabilityPolicy::default(),
            installed_at: 0,
            settings: Json::Null,
        };
        let entry = |id: &str, version: &str| rchamber_ext::StoreEntry {
            id: id.into(),
            name: id.into(),
            version: version.into(),
            description: None,
            author: None,
            icon: None,
            categories: Vec::new(),
            capabilities: Vec::new(),
            contributes: Vec::new(),
            download: format!("packages/{id}-{version}.zip"),
            sha256: "0".repeat(64),
            size: 1,
            published_at: 0,
            signature: String::new(),
        };
        let installed = vec![
            installed("old", "1.0.0", true),
            installed("same", "1.2.0", true),
            installed("folder", "1.0.0", false),
        ];
        let entries = vec![
            entry("old", "1.1.0"),
            entry("same", "1.2.0"),
            entry("folder", "2.0.0"),
        ];
        let updates = store_updates(&installed, &entries);
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].0.id, "old");
        assert_eq!(updates[0].0.version, "1.1.0");
    }

    #[test]
    fn capability_checks_follow_the_active_project_grants() {
        let dir = tempfile::tempdir().unwrap();
        let package = dir.path().join("demo");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(
            package.join("rchamber.json"),
            serde_json::json!({
                "id": "demo",
                "name": "Demo",
                "version": "1.0.0",
                "capabilities": ["storage", "exec"],
                "contributes": { "statusSection": { "title": "Demo" } }
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(package.join("main.lua"), "function status() return {} end").unwrap();
        let root = dir.path().join("registry");
        let mut host = ExtensionHost::in_process(&root);
        host.install_path(&package).unwrap();
        host.approve("demo", vec!["storage".into(), "exec".into()])
            .unwrap();
        assert!(host.capability("demo", "exec"));
        host.revoke_capability("demo", "exec", None).unwrap();
        assert!(!host.capability("demo", "exec"));
        assert!(!host.is_active("demo"));

        host.approve_capability("demo", "exec", Some("dir:/work/alpha"), false)
            .unwrap();
        host.set_active_project(Some("dir:/work/alpha".into()));
        assert!(host.capability("demo", "exec"));
        assert!(host.capability("demo", "storage"));

        host.set_active_project(Some("dir:/work/beta".into()));
        assert!(!host.capability("demo", "exec"));
        assert!(host.capability("demo", "storage"));

        host.set_active_project(None);
        assert!(!host.capability("demo", "exec"));
        host.shutdown();
    }

    #[test]
    fn viewer_capability_follows_project_grants() {
        let dir = tempfile::tempdir().unwrap();
        let package = dir.path().join("viewer");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(
            package.join("rchamber.json"),
            serde_json::json!({
                "id": "viewer",
                "name": "Viewer",
                "version": "1.0.0",
                "capabilities": ["viewer"],
                "contributes": { "statusSection": { "title": "Viewer" } }
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(package.join("main.lua"), "function status() return {} end").unwrap();
        let root = dir.path().join("registry");
        let mut host = ExtensionHost::in_process(&root);
        host.install_path(&package).unwrap();
        host.approve("viewer", Vec::new()).unwrap();
        assert!(!host.is_active("viewer"));
        assert!(!host.capability("viewer", "viewer"));

        host.approve_capability("viewer", "viewer", Some("dir:/work/alpha"), false)
            .unwrap();
        host.set_active_project(Some("dir:/work/alpha".into()));
        assert!(host.is_active("viewer"));
        assert!(host.capability("viewer", "viewer"));

        host.set_active_project(Some("dir:/work/beta".into()));
        assert!(!host.capability("viewer", "viewer"));

        host.approve_capability("viewer", "viewer", None, true)
            .unwrap();
        assert!(host.capability("viewer", "viewer"));
        host.shutdown();
    }
}
