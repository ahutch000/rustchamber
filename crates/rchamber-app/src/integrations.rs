//! Bundled catalog of curated remote MCP servers.
//!
//! The data ships inside the binary (`assets/integrations.json`); nothing is
//! fetched over the network. See `assets/README.md` for provenance and
//! licence notes. Validation runs in unit tests and can be invoked from
//! diagnostics: ids are unique, URLs and docs links are `https://` without
//! embedded credentials, and token-auth entries reference an environment
//! variable instead of carrying any secret.

use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use url::Url;

pub const CATALOG_JSON: &str = include_str!("../assets/integrations.json");
pub const CATALOG_VERSION: u32 = 1;
pub const MAX_NAME_LEN: usize = 60;
pub const MAX_DESCRIPTION_LEN: usize = 240;
pub const MAX_TAGS: usize = 12;

/// How a remote MCP server authenticates.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum IntegrationAuth {
    /// OAuth handled by OpenCode's own login flow; RustChamber never fakes it.
    Oauth,
    /// API token supplied through an environment variable reference.
    Token,
    /// No authentication.
    None,
}

impl IntegrationAuth {
    pub fn label(self) -> &'static str {
        match self {
            Self::Oauth => "OAuth sign-in",
            Self::Token => "API token",
            Self::None => "No auth",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Oauth => "OAuth",
            Self::Token => "Token",
            Self::None => "None",
        }
    }

    /// Stable string for audit details and tests.
    pub fn key(self) -> &'static str {
        match self {
            Self::Oauth => "oauth",
            Self::Token => "token",
            Self::None => "none",
        }
    }
}

/// One curated remote MCP server entry.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Integration {
    pub id: String,
    pub name: String,
    pub category: String,
    pub description: String,
    pub auth: IntegrationAuth,
    pub url: String,
    pub docs: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_header: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_prefix: Option<String>,
}

impl Integration {
    /// Key under `mcp` in the OpenCode config.
    pub fn config_key(&self) -> String {
        self.id.clone()
    }

    /// Environment variable referenced for token-auth entries.
    pub fn token_environment(&self) -> Option<&str> {
        self.token_env.as_deref()
    }

    /// OpenCode remote MCP object for this entry.
    ///
    /// Token entries write only an `{env:NAME}` reference in the header; the
    /// token itself is never part of the config written by RustChamber.
    pub fn config_value(&self) -> Value {
        let mut object = Map::new();
        object.insert("type".into(), json!("remote"));
        object.insert("url".into(), json!(self.url));
        object.insert("enabled".into(), json!(true));
        if let (IntegrationAuth::Token, Some(env), Some(header)) = (
            self.auth,
            self.token_env.as_deref(),
            self.token_header.as_deref(),
        ) {
            let prefix = self.token_prefix.as_deref().unwrap_or("");
            let mut headers = Map::new();
            headers.insert(header.to_string(), json!(format!("{prefix}{{env:{env}}}")));
            object.insert("headers".into(), Value::Object(headers));
        }
        Value::Object(object)
    }

    /// Hint shown in the consent sheet about what happens after saving.
    pub fn post_install_hint(&self) -> String {
        match self.auth {
            IntegrationAuth::Oauth => format!(
                "RustChamber only writes the server entry. Sign-in uses OpenCode's own OAuth flow: run `opencode mcp auth {}` in a terminal after saving, or restart OpenCode and complete its MCP login prompt.",
                self.id
            ),
            IntegrationAuth::Token => {
                let env = self.token_env.as_deref().unwrap_or("TOKEN");
                let header = self.token_header.as_deref().unwrap_or("Authorization");
                format!(
                    "The config stores only an environment reference ({header} uses {{env:{env}}}). Set {env} in the environment where OpenCode runs; RustChamber never stores, logs or writes the token value."
                )
            }
            IntegrationAuth::None => {
                "This public server needs no credentials. OpenCode connects to it on the next start."
                    .into()
            }
        }
    }
}

/// The full bundled catalog file.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct IntegrationCatalog {
    pub version: u32,
    #[serde(default)]
    pub snapshot: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub license_note: String,
    pub entries: Vec<Integration>,
}

static CATALOG: OnceLock<IntegrationCatalog> = OnceLock::new();

/// Parse the bundled catalog once. The file is validated by unit tests.
pub fn catalog() -> &'static IntegrationCatalog {
    CATALOG.get_or_init(|| {
        serde_json::from_str::<IntegrationCatalog>(CATALOG_JSON)
            .unwrap_or_else(|error| panic!("bundled integrations catalog is invalid: {error}"))
    })
}

/// Parse an arbitrary catalog JSON string and validate it.
pub fn parse_catalog(text: &str) -> Result<IntegrationCatalog, String> {
    let catalog: IntegrationCatalog =
        serde_json::from_str(text).map_err(|error| format!("invalid catalog JSON: {error}"))?;
    validate_catalog(&catalog)?;
    Ok(catalog)
}

/// Find one curated entry by id.
pub fn find(id: &str) -> Option<&'static Integration> {
    catalog().entries.iter().find(|entry| entry.id == id)
}

/// Validate catalog schema and invariants. Never returns secret values.
pub fn validate_catalog(catalog: &IntegrationCatalog) -> Result<(), String> {
    if catalog.version != CATALOG_VERSION {
        return Err(format!("unsupported catalog version {}", catalog.version));
    }
    if catalog.source.trim().is_empty() || catalog.license_note.trim().is_empty() {
        return Err("catalog source and license_note are required".into());
    }
    let mut seen = std::collections::BTreeSet::new();
    for entry in &catalog.entries {
        validate_entry(entry)?;
        if !seen.insert(entry.id.as_str()) {
            return Err(format!("duplicate integration id \"{}\"", entry.id));
        }
    }
    Ok(())
}

fn validate_entry(entry: &Integration) -> Result<(), String> {
    let id = entry.id.as_str();
    if id.is_empty() || id.len() > 40 {
        return Err(format!("integration id \"{id}\" must be 1-40 characters"));
    }
    if !id.chars().all(|character| {
        character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-'
    }) || id.starts_with('-')
        || id.ends_with('-')
    {
        return Err(format!(
            "integration id \"{id}\" must be lowercase letters, digits and hyphens"
        ));
    }
    let name = entry.name.trim();
    if name.is_empty() || entry.name.chars().count() > MAX_NAME_LEN {
        return Err(format!("integration \"{id}\" has an invalid name"));
    }
    if entry.category.trim().is_empty() || entry.category.chars().count() > 40 {
        return Err(format!("integration \"{id}\" has an invalid category"));
    }
    let description = entry.description.trim();
    if description.is_empty() || entry.description.chars().count() > MAX_DESCRIPTION_LEN {
        return Err(format!("integration \"{id}\" has an invalid description"));
    }
    if entry.tags.len() > MAX_TAGS {
        return Err(format!("integration \"{id}\" has too many tags"));
    }
    validate_url(&entry.url, &format!("integration \"{id}\" url"))?;
    validate_url(&entry.docs, &format!("integration \"{id}\" docs"))?;
    match entry.auth {
        IntegrationAuth::Token => {
            let env = entry
                .token_env
                .as_deref()
                .ok_or_else(|| format!("token integration \"{id}\" needs token_env"))?;
            if !valid_env_name(env) {
                return Err(format!(
                    "token integration \"{id}\" has an invalid token_env"
                ));
            }
            let header = entry
                .token_header
                .as_deref()
                .ok_or_else(|| format!("token integration \"{id}\" needs token_header"))?;
            if header.is_empty()
                || header.len() > 64
                || !header
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            {
                return Err(format!(
                    "token integration \"{id}\" has an invalid token_header"
                ));
            }
            if let Some(prefix) = entry.token_prefix.as_deref()
                && (prefix.len() > 32 || prefix.chars().any(char::is_control))
            {
                return Err(format!(
                    "token integration \"{id}\" has an invalid token_prefix"
                ));
            }
        }
        IntegrationAuth::Oauth | IntegrationAuth::None => {
            if entry.token_env.is_some()
                || entry.token_header.is_some()
                || entry.token_prefix.is_some()
            {
                return Err(format!(
                    "integration \"{id}\" sets token fields but is not token auth"
                ));
            }
        }
    }
    Ok(())
}

fn validate_url(raw: &str, label: &str) -> Result<(), String> {
    let url = Url::parse(raw).map_err(|error| format!("{label} is not a URL: {error}"))?;
    if url.scheme() != "https" {
        return Err(format!("{label} must use https"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(format!("{label} must not embed credentials"));
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err(format!("{label} must have a host"));
    }
    Ok(())
}

fn valid_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_uppercase() || name.len() > 64 {
        return false;
    }
    chars.all(|character| {
        character.is_ascii_uppercase() || character.is_ascii_digit() || character == '_'
    })
}

/// Distinct categories in stable display order.
pub fn categories(entries: &[Integration]) -> Vec<String> {
    let mut categories: Vec<String> = entries.iter().map(|entry| entry.category.clone()).collect();
    categories.sort();
    categories.dedup();
    categories
}

/// Filter entries by category and a case-insensitive all-words query matching
/// id, name, category, description, tags and URL host.
pub fn filter_entries<'a>(
    entries: &'a [Integration],
    query: &str,
    category: Option<&str>,
) -> Vec<&'a Integration> {
    let category = category.map(str::trim).filter(|value| !value.is_empty());
    let tokens: Vec<String> = query
        .split_whitespace()
        .map(|token| token.to_lowercase())
        .filter(|token| !token.is_empty())
        .collect();
    entries
        .iter()
        .filter(|entry| category.is_none_or(|wanted| entry.category == wanted))
        .filter(|entry| {
            if tokens.is_empty() {
                return true;
            }
            let mut haystack = format!(
                "{} {} {} {} {}",
                entry.id, entry.name, entry.category, entry.description, entry.url
            );
            for tag in &entry.tags {
                haystack.push(' ');
                haystack.push_str(tag);
            }
            let haystack = haystack.to_lowercase();
            tokens.iter().all(|token| haystack.contains(token))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_catalog_is_valid_and_has_twenty_to_twenty_five_entries() {
        let catalog = catalog();
        validate_catalog(catalog).unwrap();
        assert!(
            (20..=25).contains(&catalog.entries.len()),
            "expected 20-25 entries, got {}",
            catalog.entries.len()
        );
        assert!(!catalog.snapshot.is_empty());
        assert!(!catalog.license_note.is_empty());
        assert!(
            catalog
                .entries
                .iter()
                .any(|entry| entry.auth == IntegrationAuth::Oauth)
        );
        assert!(
            catalog
                .entries
                .iter()
                .any(|entry| entry.auth == IntegrationAuth::Token)
        );
        assert!(
            catalog
                .entries
                .iter()
                .any(|entry| entry.auth == IntegrationAuth::None)
        );
    }

    #[test]
    fn entries_have_unique_ids_valid_urls_and_known_auth() {
        let catalog = catalog();
        let mut ids: Vec<&str> = catalog
            .entries
            .iter()
            .map(|entry| entry.id.as_str())
            .collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), catalog.entries.len());

        for entry in &catalog.entries {
            let url = Url::parse(&entry.url).unwrap();
            assert_eq!(url.scheme(), "https", "{} url", entry.id);
            assert!(url.username().is_empty() && url.password().is_none());
            let docs = Url::parse(&entry.docs).unwrap();
            assert_eq!(docs.scheme(), "https", "{} docs", entry.id);
            assert!(!entry.description.trim().is_empty());
            assert!(entry.description.chars().count() <= MAX_DESCRIPTION_LEN);
            if entry.auth == IntegrationAuth::Token {
                let env = entry.token_env.as_deref().unwrap();
                assert!(valid_env_name(env), "{} token_env", entry.id);
                let value = entry.config_value();
                let header = entry.token_header.as_deref().unwrap();
                let rendered = value["headers"][header].as_str().unwrap();
                assert!(rendered.contains(&format!("{{env:{env}}}")));
                assert_eq!(value["type"], "remote");
                assert_eq!(value["enabled"], true);
            } else {
                assert!(entry.token_env.is_none());
                let value = entry.config_value();
                assert!(value.get("headers").is_none());
            }
        }
    }

    #[test]
    fn validation_rejects_duplicates_and_bad_entries() {
        let mut base = catalog().clone();
        let duplicate = base.entries[0].clone();
        base.entries.push(duplicate);
        assert!(validate_catalog(&base).unwrap_err().contains("duplicate"));

        let mut bad = catalog().clone();
        bad.entries[0].url = "http://insecure.example.com/mcp".into();
        assert!(validate_catalog(&bad).unwrap_err().contains("https"));

        let mut bad = catalog().clone();
        bad.entries[0].docs = "https://user:pass@example.com/docs".into();
        assert!(validate_catalog(&bad).unwrap_err().contains("credentials"));

        let mut bad = catalog().clone();
        bad.entries[0].id = "Bad Id".into();
        assert!(validate_catalog(&bad).unwrap_err().contains("lowercase"));

        let mut bad = catalog().clone();
        bad.entries[0].auth = IntegrationAuth::Token;
        bad.entries[0].token_env = None;
        assert!(validate_catalog(&bad).unwrap_err().contains("token_env"));

        let mut bad = catalog().clone();
        let token_entry = bad
            .entries
            .iter_mut()
            .find(|entry| entry.auth == IntegrationAuth::Token)
            .unwrap();
        token_entry.token_env = Some("lowercase_env".into());
        assert!(validate_catalog(&bad).unwrap_err().contains("token_env"));
    }

    #[test]
    fn parsing_rejects_malformed_json_and_unknown_auth_modes() {
        assert!(parse_catalog("{").is_err());
        let bad = CATALOG_JSON.replace("\"oauth\"", "\"magic\"");
        assert!(parse_catalog(&bad).is_err());
    }

    #[test]
    fn filter_matches_name_category_tags_and_multi_word_queries() {
        let entries = &catalog().entries;
        let github = filter_entries(entries, "github", Some("Developer tools"));
        assert_eq!(github.len(), 1);
        assert_eq!(github[0].id, "github");
        // Free-text queries also match descriptions (DeepWiki mentions GitHub).
        assert!(
            filter_entries(entries, "github", None)
                .iter()
                .any(|entry| entry.id == "deepwiki")
        );

        let databases = filter_entries(entries, "", Some("Databases"));
        assert!(!databases.is_empty());
        assert!(databases.iter().all(|entry| entry.category == "Databases"));

        let multi = filter_entries(entries, "pull requests", Some("Developer tools"));
        assert!(multi.iter().any(|entry| entry.id == "github"));

        let none = filter_entries(entries, "zzzz-no-such-thing", None);
        assert!(none.is_empty());

        let categories = categories(entries);
        assert!(categories.contains(&"Databases".to_string()));
        let mut sorted = categories.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted, categories);
    }

    #[test]
    fn token_config_value_references_environment_without_a_secret() {
        let entry = find("apify").unwrap();
        let value = entry.config_value();
        let rendered = serde_json::to_string(&value).unwrap();
        assert!(rendered.contains("{env:APIFY_TOKEN}"));
        assert!(rendered.contains("Bearer "));
        assert!(value["headers"]["Authorization"].is_string());
        assert!(entry.post_install_hint().contains("APIFY_TOKEN"));
        let oauth = find("github").unwrap();
        assert!(
            oauth
                .post_install_hint()
                .contains("opencode mcp auth github")
        );
        assert!(
            !oauth
                .post_install_hint()
                .to_lowercase()
                .contains("auto-login")
        );
    }
}
