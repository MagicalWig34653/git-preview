//! Token for private repositories. Git asks for it through `GIT_ASKPASS`; the helper is this very
//! program (no shell script). The token is read from `GIT_TOKEN_FILE` each time Git asks, so it is
//! never in the environment, an argument, the Git configuration or the log, and can be rotated
//! without a restart.

/// Set for Git only: switches this program into askpass mode and names the one origin
/// (`scheme://host[:port]`) the token belongs to.
pub const ORIGIN_VAR: &str = "GIT_PREVIEW_ASKPASS_ORIGIN";

/// `scheme://host[:port]` of an http(s) URL, lowercased; `None` for anything else.
pub fn origin(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "https" && scheme != "http" {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = authority.rsplit('@').next()?;
    (!host.is_empty()).then(|| format!("{scheme}://{}", host.to_ascii_lowercase()))
}

pub fn has_credentials(url: &str) -> bool {
    match url.split_once("://") {
        Some((scheme, rest)) if scheme.to_ascii_lowercase().starts_with("http") => {
            rest.split(['/', '?', '#']).next().is_some_and(|a| a.contains('@'))
        }
        _ => false,
    }
}

/// The token may only travel encrypted, or to this machine itself.
pub fn safe_for_token(url: &str) -> bool {
    origin(url).is_some_and(|o| {
        let loopback = ["http://127.0.0.1", "http://localhost", "http://[::1]"];
        o.starts_with("https://")
            || loopback
                .iter()
                .any(|l| o.strip_prefix(l).is_some_and(|p| p.is_empty() || p.starts_with(':')))
    })
}

pub fn read(path: &std::path::Path) -> Result<String, String> {
    let text = std::fs::read_to_string(path).map_err(|e| {
        let hint = match e.kind() {
            std::io::ErrorKind::PermissionDenied => {
                " (it must belong to the user git-preview runs as, uid 10001 in the image: chown 10001, chmod 600)"
            }
            _ => "",
        };
        format!("cannot read GIT_TOKEN_FILE: {e}{hint}")
    })?;
    let token = text.trim();
    if token.is_empty() || token.contains(char::is_control) {
        return Err("GIT_TOKEN_FILE must hold exactly one non-empty line".into());
    }
    Ok(token.to_string())
}

/// Answer to a prompt of Git (`Username for '<url>': ` / `Password for '<url>': `). Nothing is
/// answered for any other origin, e.g. after a redirect.
pub fn answer(prompt: &str, allowed: &str, token: impl FnOnce() -> Result<String, String>) -> Option<String> {
    let url = prompt.split('\'').nth(1)?;
    if origin(url)? != allowed {
        return None;
    }
    if prompt.starts_with("Username") {
        Some("x-access-token".into())
    } else if prompt.starts_with("Password") {
        token().ok()
    } else {
        None
    }
}
