//! Per-project capability policy: global grants plus project-scoped grants.
//!
//! Persisted shape: `{ "global_grants": [...], "project_grants": { "<project>": [...] } }`.
//! Legacy all-or-nothing grant lists migrate by turning every granted
//! capability into a global grant, so existing installations keep working.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::origin::{canonical_network_capability, is_network_capability};

/// True when `grant` covers the requested `capability`.
///
/// `network:` capabilities (and all http(s) origin checks) are matched by exact
/// canonical origin: `network:https://api.example.com` never covers a different
/// host, subdomain or port. Other capabilities keep the namespace rule: an
/// exact match, or a prefix followed by `:` (`storage` covers `storage:read`).
pub fn grant_covers(grant: &str, capability: &str) -> bool {
    if is_network_capability(grant) || is_network_capability(capability) {
        let (Some(grant), Some(capability)) = (
            canonical_network_capability(grant),
            canonical_network_capability(capability),
        ) else {
            return false;
        };
        return grant == capability;
    }
    grant == capability
        || capability
            .strip_prefix(grant)
            .is_some_and(|rest| rest.starts_with(':'))
}

/// Where a capability was granted from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GrantScope {
    /// Granted for every project (and for calls without a project context).
    Global,
    /// Granted only while working inside one project.
    Project,
}

impl GrantScope {
    pub fn label(self) -> &'static str {
        match self {
            Self::Global => "All projects",
            Self::Project => "This project",
        }
    }
}

/// Decision for one requested capability in one project context.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CapabilityDecision {
    /// Covered by a global grant; no prompt is needed in any project.
    AllowedGlobal,
    /// Covered by a grant recorded for this project only.
    AllowedProject,
    /// No global or project grant covers it; prompt the user before allowing.
    NeedsRequest,
}

impl CapabilityDecision {
    pub fn is_allowed(self) -> bool {
        !matches!(self, Self::NeedsRequest)
    }

    pub fn requires_request(self) -> bool {
        matches!(self, Self::NeedsRequest)
    }

    pub fn scope(self) -> Option<GrantScope> {
        match self {
            Self::AllowedGlobal => Some(GrantScope::Global),
            Self::AllowedProject => Some(GrantScope::Project),
            Self::NeedsRequest => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::AllowedGlobal => "Allowed for all projects",
            Self::AllowedProject => "Allowed for this project",
            Self::NeedsRequest => "Needs approval",
        }
    }
}

/// Resolution of a requested capability list for one project.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CapabilityResolution {
    /// Number of unique capabilities requested.
    pub requested: usize,
    /// Capabilities that would be missing without a grant made for this project.
    pub project_scoped: Vec<String>,
    /// Capabilities with no covering grant; these must be requested from the user.
    pub missing: Vec<String>,
}

impl CapabilityResolution {
    /// Every requested capability is covered without prompting.
    pub fn all_granted(&self) -> bool {
        self.missing.is_empty()
    }

    /// At least one capability must be requested from the user.
    pub fn needs_request(&self) -> bool {
        !self.missing.is_empty()
    }

    /// True when `capability` is covered in this resolution.
    pub fn allows(&self, capability: &str) -> bool {
        !self.missing.iter().any(|missing| missing == capability)
    }
}

/// Persistent capability policy for one extension or integration.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CapabilityPolicy {
    /// Capabilities granted for every project.
    #[serde(default)]
    pub global_grants: BTreeSet<String>,
    /// Capabilities granted only inside the keyed project.
    #[serde(default)]
    pub project_grants: BTreeMap<String, BTreeSet<String>>,
}

impl CapabilityPolicy {
    pub fn new() -> Self {
        Self::default()
    }

    /// Migrate a legacy all-or-nothing grant list: every granted capability
    /// becomes a global grant, preserving exactly what was already allowed.
    pub fn from_legacy_grants<I, S>(grants: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            global_grants: grants.into_iter().map(Into::into).collect(),
            project_grants: BTreeMap::new(),
        }
    }

    /// Prefer an existing policy; fall back to migrating the legacy grants.
    pub fn migrate_or_keep<I, S>(policy: Option<Self>, legacy_grants: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        policy.unwrap_or_else(|| Self::from_legacy_grants(legacy_grants))
    }

    /// Flat global grant list for compatibility with `InstalledExtension.grants`.
    pub fn legacy_grants(&self) -> Vec<String> {
        self.global_grants.iter().cloned().collect()
    }

    pub fn is_empty(&self) -> bool {
        self.global_grants.is_empty() && self.project_grants.values().all(BTreeSet::is_empty)
    }

    pub fn grant_global(&mut self, capability: impl Into<String>) {
        self.global_grants.insert(capability.into());
    }

    pub fn revoke_global(&mut self, capability: &str) -> bool {
        self.global_grants.remove(capability)
    }

    /// Grant `capability` inside `project` only. Empty project ids are ignored;
    /// callers that have no project context must use global grants.
    pub fn grant_for_project(&mut self, project: impl AsRef<str>, capability: impl Into<String>) {
        let project = project.as_ref();
        if project.trim().is_empty() {
            return;
        }
        self.project_grants
            .entry(project.to_string())
            .or_default()
            .insert(capability.into());
    }

    pub fn revoke_for_project(&mut self, project: &str, capability: &str) -> bool {
        let Some(grants) = self.project_grants.get_mut(project) else {
            return false;
        };
        let removed = grants.remove(capability);
        if grants.is_empty() {
            self.project_grants.remove(project);
        }
        removed
    }

    /// Drop every project-scoped grant for `project`.
    pub fn remove_project(&mut self, project: &str) -> bool {
        self.project_grants.remove(project).is_some()
    }

    pub fn global_covers(&self, capability: &str) -> bool {
        self.global_grants
            .iter()
            .any(|grant| grant_covers(grant, capability))
    }

    pub fn project_covers(&self, project: &str, capability: &str) -> bool {
        if project.trim().is_empty() {
            return false;
        }
        self.project_grants
            .get(project)
            .is_some_and(|grants| grants.iter().any(|grant| grant_covers(grant, capability)))
    }

    /// Scope that covers `capability` in `project`, if any. Global wins when
    /// both scopes cover it.
    pub fn scope_for(&self, capability: &str, project: Option<&str>) -> Option<GrantScope> {
        if self.global_covers(capability) {
            return Some(GrantScope::Global);
        }
        if let Some(project) = project
            && self.project_covers(project, capability)
        {
            return Some(GrantScope::Project);
        }
        None
    }

    /// Decide one requested capability for `project` (`None` = no project context,
    /// so only global grants apply).
    pub fn decide(&self, capability: &str, project: Option<&str>) -> CapabilityDecision {
        match self.scope_for(capability, project) {
            Some(GrantScope::Global) => CapabilityDecision::AllowedGlobal,
            Some(GrantScope::Project) => CapabilityDecision::AllowedProject,
            None => CapabilityDecision::NeedsRequest,
        }
    }

    pub fn allows(&self, capability: &str, project: Option<&str>) -> bool {
        self.decide(capability, project).is_allowed()
    }

    /// True when any global or project-scoped grant covers `capability`.
    pub fn covered_anywhere(&self, capability: &str) -> bool {
        if self.global_covers(capability) {
            return true;
        }
        self.project_grants
            .keys()
            .any(|project| self.project_covers(project, capability))
    }

    /// Union of every global and project-scoped grant, sorted and deduplicated.
    pub fn all_grants(&self) -> Vec<String> {
        let mut all = self.global_grants.clone();
        for grants in self.project_grants.values() {
            all.extend(grants.iter().cloned());
        }
        all.into_iter().collect()
    }

    /// Resolve a requested capability list for one project, separating
    /// project-scoped grants from capabilities that need a user prompt.
    pub fn resolve(&self, requested: &[String], project: Option<&str>) -> CapabilityResolution {
        let mut resolution = CapabilityResolution::default();
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        for capability in requested {
            if !seen.insert(capability.as_str()) {
                continue;
            }
            resolution.requested += 1;
            match self.decide(capability, project) {
                CapabilityDecision::AllowedGlobal => {}
                CapabilityDecision::AllowedProject => {
                    resolution.project_scoped.push(capability.clone());
                }
                CapabilityDecision::NeedsRequest => {
                    resolution.missing.push(capability.clone());
                }
            }
        }
        resolution
    }

    /// Capabilities from `requested` that need a user prompt in `project`.
    pub fn needs_request(&self, requested: &[String], project: Option<&str>) -> Vec<String> {
        self.resolve(requested, project).missing
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caps(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_string()).collect()
    }

    #[test]
    fn legacy_all_or_nothing_grants_migrate_to_global_grants() {
        let policy = CapabilityPolicy::from_legacy_grants(["storage", "exec"]);
        assert_eq!(policy.legacy_grants(), caps(&["exec", "storage"]));
        assert!(policy.project_grants.is_empty());
        for project in [None, Some("dir:/work/alpha"), Some("dir:/work/beta")] {
            assert_eq!(
                policy.decide("storage", project),
                CapabilityDecision::AllowedGlobal
            );
            assert_eq!(
                policy.decide("exec", project),
                CapabilityDecision::AllowedGlobal
            );
            assert!(policy.allows("exec", project));
        }
        assert!(
            policy
                .resolve(&caps(&["storage", "exec"]), None)
                .all_granted()
        );
        assert!(!policy.is_empty());
    }

    #[test]
    fn migration_prefers_an_existing_policy_and_dedups_legacy_grants() {
        let mut existing = CapabilityPolicy::new();
        existing.grant_for_project("dir:/work/alpha", "exec");
        let kept = CapabilityPolicy::migrate_or_keep(Some(existing.clone()), ["storage"]);
        assert_eq!(kept, existing);

        let migrated = CapabilityPolicy::migrate_or_keep(None, ["storage", "storage", "prompt"]);
        assert_eq!(
            migrated.global_grants,
            ["prompt".to_string(), "storage".to_string()]
                .into_iter()
                .collect()
        );
        let restored: CapabilityPolicy = serde_json::from_str("{}").unwrap();
        assert!(restored.is_empty());
    }

    #[test]
    fn serialized_shape_is_global_grants_plus_project_grants() {
        let mut policy = CapabilityPolicy::new();
        policy.grant_global("storage");
        policy.grant_for_project("dir:/work/alpha", "exec");

        let value = serde_json::to_value(&policy).unwrap();
        assert_eq!(value["global_grants"], serde_json::json!(["storage"]));
        assert_eq!(
            value["project_grants"],
            serde_json::json!({"dir:/work/alpha": ["exec"]})
        );
        let restored: CapabilityPolicy = serde_json::from_value(value).unwrap();
        assert_eq!(restored, policy);
    }

    #[test]
    fn project_grants_apply_only_inside_that_project() {
        let mut policy = CapabilityPolicy::new();
        policy.grant_for_project("dir:/work/alpha", "exec");

        assert_eq!(
            policy.decide("exec", Some("dir:/work/alpha")),
            CapabilityDecision::AllowedProject
        );
        assert_eq!(
            policy.scope_for("exec", Some("dir:/work/alpha")),
            Some(GrantScope::Project)
        );
        assert_eq!(
            policy.decide("exec", Some("dir:/work/beta")),
            CapabilityDecision::NeedsRequest
        );
        assert_eq!(
            policy.decide("exec", None),
            CapabilityDecision::NeedsRequest
        );
        assert_eq!(
            policy.decide("exec", Some("")),
            CapabilityDecision::NeedsRequest
        );
        assert!(!policy.allows("exec", Some("dir:/work/beta")));

        let alpha = policy.resolve(&caps(&["exec", "storage"]), Some("dir:/work/alpha"));
        assert_eq!(alpha.requested, 2);
        assert_eq!(alpha.project_scoped, caps(&["exec"]));
        assert_eq!(alpha.missing, caps(&["storage"]));
        assert!(alpha.needs_request());
        assert!(!alpha.all_granted());
        assert!(alpha.allows("exec"));
        assert!(!alpha.allows("storage"));

        let beta = policy.resolve(&caps(&["exec"]), Some("dir:/work/beta"));
        assert_eq!(beta.missing, caps(&["exec"]));
        assert!(beta.project_scoped.is_empty());
    }

    #[test]
    fn resolving_after_granting_missing_capabilities_unlocks_the_extension() {
        let mut policy = CapabilityPolicy::new();
        let requested = caps(&["storage", "exec"]);
        let before = policy.resolve(&requested, Some("dir:/work/alpha"));
        assert_eq!(before.missing, requested);
        assert!(before.needs_request());
        assert_eq!(
            policy.needs_request(&requested, Some("dir:/work/alpha")),
            requested
        );

        policy.grant_global("storage");
        policy.grant_for_project("dir:/work/alpha", "exec");
        let after = policy.resolve(&requested, Some("dir:/work/alpha"));
        assert!(after.all_granted());
        assert!(!after.needs_request());
        assert!(after.missing.is_empty());
        assert_eq!(after.project_scoped, caps(&["exec"]));
        // The same grant list does not unlock another project.
        let other = policy.resolve(&requested, Some("dir:/work/beta"));
        assert_eq!(other.missing, caps(&["exec"]));
    }

    #[test]
    fn global_grants_apply_without_project_context_and_take_priority() {
        let mut policy = CapabilityPolicy::new();
        policy.grant_global("storage");
        policy.grant_for_project("dir:/work/alpha", "storage");

        assert_eq!(
            policy.decide("storage", None),
            CapabilityDecision::AllowedGlobal
        );
        assert_eq!(
            policy.decide("storage", Some("dir:/work/alpha")),
            CapabilityDecision::AllowedGlobal
        );
        assert_eq!(
            policy.scope_for("storage", Some("dir:/work/alpha")),
            Some(GrantScope::Global)
        );
        assert_eq!(
            policy
                .resolve(&caps(&["storage"]), None)
                .project_scoped
                .len(),
            0
        );
        assert!(policy.resolve(&caps(&["storage"]), None).all_granted());
    }

    #[test]
    fn network_grants_match_only_the_exact_canonical_origin() {
        assert!(grant_covers(
            "network:https://api.example.com",
            "network:https://api.example.com"
        ));
        // Canonical equivalents match (case, default port, trailing slash).
        assert!(grant_covers(
            "network:HTTPS://API.Example.COM:443/",
            "network:https://api.example.com"
        ));
        assert!(grant_covers(
            "network:https://api.example.com",
            "network:https://api.example.com/"
        ));
        // A colon in a different port must not behave like a namespace prefix.
        assert!(!grant_covers(
            "network:https://api.example.com",
            "network:https://api.example.com:8443"
        ));
        assert!(!grant_covers(
            "network:https://api.example.com:8443",
            "network:https://api.example.com"
        ));
        assert!(!grant_covers(
            "network:https://api.example.com",
            "network:https://sub.api.example.com"
        ));
        assert!(!grant_covers(
            "network:https://api.example.com",
            "network:https://api.example.com.evil.com"
        ));
        assert!(!grant_covers(
            "network:https://api.example.com",
            "network:https://evil.com\\@api.example.com"
        ));
        assert!(!grant_covers("network", "network:https://api.example.com"));
        assert!(!grant_covers(
            "network:https://api.example.com",
            "network:https://api.example.com/../x"
        ));
        assert!(!grant_covers(
            "network:https://api.example.com",
            "network:http://api.example.com"
        ));
    }

    #[test]
    fn capability_matching_follows_the_existing_prefix_rule() {
        assert!(grant_covers("storage", "storage"));
        assert!(grant_covers("storage", "storage:read"));
        assert!(!grant_covers("storage", "storagex"));
        assert!(!grant_covers("storage:read", "storage"));
        assert!(grant_covers(
            "network:https://api.example.com",
            "network:https://api.example.com"
        ));
        assert!(!grant_covers(
            "network:https://api.example.com",
            "network:https://evil.example.com"
        ));

        let mut policy = CapabilityPolicy::new();
        policy.grant_global("storage");
        assert!(policy.allows("storage:read", None));
        policy.grant_for_project("dir:/work/alpha", "network:https://api.example.com");
        assert!(policy.allows("network:https://api.example.com", Some("dir:/work/alpha")));
        assert!(!policy.allows("network:https://evil.example.com", Some("dir:/work/alpha")));
    }

    #[test]
    fn revoking_and_removing_projects_keeps_the_policy_tidy() {
        let mut policy = CapabilityPolicy::new();
        policy.grant_global("storage");
        policy.grant_global("prompt");
        assert!(policy.revoke_global("prompt"));
        assert!(!policy.revoke_global("prompt"));
        assert_eq!(policy.legacy_grants(), caps(&["storage"]));

        policy.grant_for_project("dir:/work/alpha", "exec");
        policy.grant_for_project("dir:/work/alpha", "storage:read");
        assert!(policy.revoke_for_project("dir:/work/alpha", "exec"));
        assert!(!policy.revoke_for_project("dir:/work/alpha", "exec"));
        assert!(policy.project_grants.contains_key("dir:/work/alpha"));
        assert!(policy.revoke_for_project("dir:/work/alpha", "storage:read"));
        assert!(!policy.project_grants.contains_key("dir:/work/alpha"));

        policy.grant_for_project("dir:/work/beta", "exec");
        assert!(policy.remove_project("dir:/work/beta"));
        assert!(!policy.remove_project("dir:/work/beta"));
        assert!(policy.project_grants.is_empty());
    }

    #[test]
    fn empty_project_ids_are_never_granted() {
        let mut policy = CapabilityPolicy::new();
        policy.grant_for_project("", "exec");
        policy.grant_for_project("   ", "exec");
        assert!(policy.project_grants.is_empty());
        assert!(policy.is_empty());
        assert!(!policy.project_covers("", "exec"));
        assert!(!policy.allows("exec", Some("")));
    }

    #[test]
    fn covered_anywhere_and_all_grants_union_every_scope() {
        let mut policy = CapabilityPolicy::new();
        policy.grant_global("storage");
        policy.grant_for_project("dir:/work/alpha", "exec");
        policy.grant_for_project("dir:/work/beta", "exec");
        policy.grant_for_project("dir:/work/beta", "prompt");
        assert!(policy.covered_anywhere("storage"));
        assert!(policy.covered_anywhere("exec"));
        assert!(!policy.covered_anywhere("files"));
        assert_eq!(policy.all_grants(), caps(&["exec", "prompt", "storage"]));
        assert_eq!(CapabilityPolicy::new().all_grants(), Vec::<String>::new());
    }

    #[test]
    fn resolve_dedups_requests_and_empty_requests_are_trivially_allowed() {
        let policy = CapabilityPolicy::new();
        let empty = policy.resolve(&[], Some("dir:/work/alpha"));
        assert_eq!(empty.requested, 0);
        assert!(empty.all_granted());
        assert!(!empty.needs_request());

        let resolution = policy.resolve(&caps(&["exec", "exec", "storage"]), None);
        assert_eq!(resolution.requested, 2);
        assert_eq!(resolution.missing, caps(&["exec", "storage"]));
    }

    #[test]
    fn decision_and_scope_labels_are_user_facing() {
        assert_eq!(
            CapabilityDecision::AllowedGlobal.label(),
            "Allowed for all projects"
        );
        assert_eq!(
            CapabilityDecision::AllowedProject.label(),
            "Allowed for this project"
        );
        assert_eq!(CapabilityDecision::NeedsRequest.label(), "Needs approval");
        assert_eq!(GrantScope::Global.label(), "All projects");
        assert_eq!(GrantScope::Project.label(), "This project");
        assert_eq!(
            CapabilityDecision::AllowedProject.scope(),
            Some(GrantScope::Project)
        );
        assert_eq!(CapabilityDecision::NeedsRequest.scope(), None);
        assert!(CapabilityDecision::NeedsRequest.requires_request());
        assert!(CapabilityDecision::AllowedGlobal.is_allowed());
    }
}
