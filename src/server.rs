//! HTTP layer: `?git=` selects a stand via cookie, everything else is served from the stand.
use crate::config::Config;
use crate::refs::{RefInput, is_full_sha, parse};
use crate::repo::{Error, Repo};
use axum::{
    Router,
    body::Body,
    extract::State,
    http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::get,
};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

struct App {
    cfg: Config,
    repo: Repo,
}

type Shared = Arc<App>;

/// Opens the repository, prepares the default stand (errors only logged), starts the hourly
/// cleanup and returns the router.
pub async fn app(cfg: Config) -> Result<Router, String> {
    let repo = Repo::open(cfg.clone()).await?;
    if let Err(e) = repo.default_stand().await {
        tracing::warn!("default stand not ready yet: {e:?}");
    }
    let shared: Shared = Arc::new(App { cfg, repo });
    let bg = shared.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(3600));
        loop {
            tick.tick().await;
            bg.repo.cleanup().await;
        }
    });
    Ok(Router::new()
        .route("/_preview/health", get(|| async { "ok" }))
        .route("/robots.txt", get(|| async { "User-agent: *\nDisallow: /\n" }))
        .fallback(handle)
        .layer(axum::middleware::map_response(no_index))
        .with_state(shared))
}

async fn no_index(mut res: Response) -> Response {
    let h = res.headers_mut();
    h.insert("x-robots-tag", HeaderValue::from_static("noindex, nofollow"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

async fn handle(State(app): State<Shared>, method: Method, uri: Uri, headers: HeaderMap) -> Response {
    if method != Method::GET && method != Method::HEAD {
        return page(StatusCode::METHOD_NOT_ALLOWED, Msg::Unsupported, &app.cfg.ref_param);
    }
    let query = uri.query().unwrap_or("");
    let pairs: Vec<(String, String)> = form_urlencoded::parse(query.as_bytes()).into_owned().collect();
    if let Some((_, value)) = pairs.iter().find(|(k, _)| *k == app.cfg.ref_param) {
        return select(&app, uri.path(), &pairs, value).await;
    }
    let cookie = cookie_value(&headers, &app.cfg.cookie_name);
    let sha = match app.repo.stand_for(cookie.as_deref()).await {
        Ok(s) => s,
        Err(e) => return error_page(e, &app.cfg.ref_param),
    };
    serve_file(&app, &sha, uri.path(), method == Method::HEAD).await
}

async fn select(app: &App, path: &str, pairs: &[(String, String)], value: &str) -> Response {
    let input = match parse(value) {
        Ok(i) => i,
        Err(_) => return page(StatusCode::BAD_REQUEST, Msg::InvalidRef, &app.cfg.ref_param),
    };
    let rest: Vec<&(String, String)> = pairs.iter().filter(|(k, _)| *k != app.cfg.ref_param).collect();
    // never redirect to another host (`//host`)
    let mut location = if path.starts_with("//") || path.starts_with("/\\") || !path.starts_with('/') {
        "/".to_string()
    } else {
        path.to_string()
    };
    if !rest.is_empty() {
        let mut s = form_urlencoded::Serializer::new(String::new());
        for (k, v) in rest {
            s.append_pair(k, v);
        }
        location = format!("{location}?{}", s.finish());
    }
    let name = &app.cfg.cookie_name;
    let cookie = match input {
        RefInput::Clear => format!("{name}=; Path=/; Max-Age=0; HttpOnly; Secure; SameSite=Lax"),
        input => match app.repo.select(&input).await {
            Ok(sha) => format!("{name}={sha}; Path=/; Max-Age=86400; HttpOnly; Secure; SameSite=Lax"),
            Err(e) => return error_page(e, &app.cfg.ref_param),
        },
    };
    let mut res = StatusCode::FOUND.into_response();
    let h = res.headers_mut();
    if let (Ok(loc), Ok(c)) = (HeaderValue::from_str(&location), HeaderValue::from_str(&cookie)) {
        h.insert(header::LOCATION, loc);
        h.insert(header::SET_COOKIE, c);
        res
    } else {
        page(StatusCode::BAD_REQUEST, Msg::InvalidRef, &app.cfg.ref_param)
    }
}

fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|p| p.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.to_string())
        .filter(|v| is_full_sha(v))
}

async fn serve_file(app: &App, sha: &str, raw_path: &str, head: bool) -> Response {
    let root = app.repo.stand_dir(sha);
    let Some(file) = resolve_path(&root, &app.cfg.docroot_subdir, raw_path) else {
        return page(StatusCode::NOT_FOUND, Msg::MissingPage, &app.cfg.ref_param);
    };
    let file = if file.is_dir() { file.join("index.html") } else { file };
    // the canonical file must stay inside the stand (no symlink out of it)
    let (Ok(real), Ok(real_root)) = (std::fs::canonicalize(&file), std::fs::canonicalize(&root)) else {
        return page(StatusCode::NOT_FOUND, Msg::MissingPage, &app.cfg.ref_param);
    };
    if !real.starts_with(&real_root) || !real.is_file() {
        return page(StatusCode::NOT_FOUND, Msg::MissingPage, &app.cfg.ref_param);
    }
    let Ok(bytes) = tokio::fs::read(&real).await else {
        return page(StatusCode::NOT_FOUND, Msg::MissingPage, &app.cfg.ref_param);
    };
    let mime = mime_guess::from_path(&real).first_or_octet_stream();
    let ct = if mime.type_() == "text" {
        format!("{mime}; charset=utf-8")
    } else {
        mime.to_string()
    };
    let len = bytes.len();
    let body = if head { Body::empty() } else { Body::from(bytes) };
    let mut res = Response::new(body);
    let h = res.headers_mut();
    if let Ok(v) = HeaderValue::from_str(&ct) {
        h.insert(header::CONTENT_TYPE, v);
    }
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
    res
}

/// Maps the URL path to a file below `root/docroot`. Rejects `..`, `.git` and anything odd.
fn resolve_path(root: &Path, docroot: &str, raw_path: &str) -> Option<PathBuf> {
    let decoded = percent_encoding::percent_decode_str(raw_path).decode_utf8().ok()?;
    let mut p = root.to_path_buf();
    if !docroot.is_empty() {
        p.push(docroot);
    }
    for part in decoded.split('/').filter(|s| !s.is_empty()) {
        if part == ".git" || part.contains(['\\', '\0']) {
            return None;
        }
        let mut comps = Path::new(part).components();
        match (comps.next(), comps.next()) {
            (Some(Component::Normal(c)), None) => p.push(c),
            _ => return None,
        }
    }
    Some(p)
}

fn error_page(e: Error, param: &str) -> Response {
    match e {
        Error::NotFound => page(StatusCode::NOT_FOUND, Msg::UnknownRef, param),
        Error::Full | Error::Unavailable => page(StatusCode::SERVICE_UNAVAILABLE, Msg::Unavailable, param),
    }
}

enum Msg {
    InvalidRef,
    UnknownRef,
    MissingPage,
    Unavailable,
    Unsupported,
}

/// Fixed, neutral pages: never a path, a token or Git output. Each one names the way back.
fn page(status: StatusCode, msg: Msg, param: &str) -> Response {
    let text = match msg {
        Msg::InvalidRef => "This is not a valid branch, pull request or commit.",
        Msg::UnknownRef => "This branch, pull request or commit does not exist (or is not reachable from a branch).",
        Msg::MissingPage => "This page does not exist in the selected state.",
        Msg::Unavailable => "This preview is not available right now. Please try again later.",
        Msg::Unsupported => "This request is not supported.",
    };
    // the parameter name comes from the configuration, keep it out of the markup anyway
    let param: String = param
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    let html = format!(
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><title>Preview</title>\
         <p>{text}</p><p>Back to the default state: <a href=\"/?{param}=-\">/?{param}=-</a></p></html>"
    );
    (status, [(header::CONTENT_TYPE, "text/html; charset=utf-8")], html).into_response()
}
