//! All settings come from the environment.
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
        let default_ref = s("DEFAULT_REF", "main");
        if crate::refs::parse(&default_ref).is_err() {
            return Err("DEFAULT_REF is not a valid branch name".into());
        }
        let docroot_subdir = s("DOCROOT_SUBDIR", "").trim_matches('/').to_string();
        if docroot_subdir.split('/').any(|c| c == ".." || c == ".") {
            return Err("DOCROOT_SUBDIR must not contain . or ..".into());
        }
        Ok(Config {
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
