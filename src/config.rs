//! All settings come from the environment.
use crate::token;
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct Config {
    pub repo_url: String,
    pub data_dir: PathBuf,
    pub listen: String,
    pub default_ref: String,
    pub ref_param: String,
    pub cookie_name: String,
    pub docroot_subdir: String,
    pub max_refs: usize,
    pub cleanup_days: u64,
    pub max_disk_mb: u64,
    pub fetch_interval_secs: u64,
    /// file with a read-only token for a private repository
    pub git_token_file: Option<PathBuf>,
    /// `host:port` of PHP-FPM; unset = static files only, PHP source is never served
    pub php_fpm: Option<String>,
    /// name prefixes of cookies PHP never sees: [`LOGIN_COOKIES`] plus `PHP_HIDE_COOKIES`
    pub php_hide_cookies: Vec<String>,
    /// lowercase name prefixes of request headers PHP never sees: [`LOGIN_HEADERS`] plus `PHP_HIDE_HEADERS`
    pub php_hide_headers: Vec<String>,
}

/// Session cookies of common login proxies.
const LOGIN_COOKIES: [&str; 5] = [
    "_oauth2_proxy",
    "_forward_auth",
    "authelia_session",
    "authentik_",
    "CF_Authorization",
];

/// Headers in which common login proxies hand on the login of the visitor.
const LOGIN_HEADERS: [&str; 9] = [
    "cf-access-",
    "proxy-authorization",
    "x-amzn-oidc-",
    "x-auth-request-",
    "x-authentik-",
    "x-forwarded-access-token",
    "x-forwarded-id-token",
    "x-goog-iap-jwt-assertion",
    "x-pomerium-",
];

/// Built-in prefixes plus the comma separated ones of the operator.
fn prefixes(built_in: &[&str], extra: String) -> Vec<String> {
    built_in
        .iter()
        .copied()
        .chain(extra.split(',').map(str::trim))
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect()
}

impl Config {
    pub fn from_env() -> Result<Self, String> {
        Self::from_lookup(|k| std::env::var(k).ok())
    }

    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let s = |k: &str, d: &str| get(k).filter(|v| !v.is_empty()).unwrap_or_else(|| d.to_string());
        fn num<T: std::str::FromStr>(k: &str, v: String) -> Result<T, String> {
            v.parse().map_err(|_| format!("{k} must be a number"))
        }
        let repo_url = get("REPO_URL")
            .filter(|v| !v.is_empty())
            .ok_or("REPO_URL is required")?;
        if token::has_credentials(&repo_url) {
            return Err("REPO_URL must not contain credentials, use GIT_TOKEN_FILE".into());
        }
        let git_token_file = get("GIT_TOKEN_FILE").filter(|v| !v.is_empty()).map(PathBuf::from);
        if git_token_file.is_some() && !token::safe_for_token(&repo_url) {
            return Err("GIT_TOKEN_FILE needs an https REPO_URL".into());
        }
        let default_ref = s("DEFAULT_REF", "main");
        if crate::refs::parse(&default_ref).is_err() {
            return Err("DEFAULT_REF is not a valid branch name".into());
        }
        let docroot_subdir = s("DOCROOT_SUBDIR", "").trim_matches('/').to_string();
        if docroot_subdir.split('/').any(|c| c == ".." || c == ".") {
            return Err("DOCROOT_SUBDIR must not contain . or ..".into());
        }
        Ok(Config {
            git_token_file,
            php_fpm: get("PHP_FPM").filter(|v| !v.is_empty()),
            php_hide_cookies: prefixes(&LOGIN_COOKIES, s("PHP_HIDE_COOKIES", "")),
            php_hide_headers: prefixes(&LOGIN_HEADERS, s("PHP_HIDE_HEADERS", "").to_ascii_lowercase()),
            repo_url,
            data_dir: PathBuf::from(s("DATA_DIR", "/data")),
            listen: s("LISTEN", "0.0.0.0:8080"),
            default_ref,
            ref_param: s("REF_PARAM", "git"),
            cookie_name: s("COOKIE_NAME", "preview_ref"),
            docroot_subdir,
            max_refs: num("MAX_REFS", s("MAX_REFS", "20"))?,
            cleanup_days: num("CLEANUP_DAYS", s("CLEANUP_DAYS", "7"))?,
            max_disk_mb: num("MAX_DISK_MB", s("MAX_DISK_MB", "2048"))?,
            fetch_interval_secs: num("FETCH_INTERVAL_SECS", s("FETCH_INTERVAL_SECS", "30"))?,
        })
    }
}
