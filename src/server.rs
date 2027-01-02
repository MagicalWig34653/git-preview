//! HTTP layer: `?git=` selects a stand via cookie, everything else is served from the stand;
//! PHP scripts run in the PHP-FPM container, if one is configured.
use crate::config::Config;
use crate::php;
use crate::refs::{RefInput, Selection, parse};
use crate::repo::{Error, Repo};
use axum::{
    Router,
    body::Body,
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::get,
};
use std::net::SocketAddr;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio_util::io::ReaderStream;

struct App {
    cfg: Config,
    repo: Repo,
}

type Shared = Arc<App>;

/// Largest request body passed on to PHP.
const MAX_BODY: usize = 8 * 1024 * 1024;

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
        .layer(axum::middleware::from_fn_with_state(shared.clone(), refuse_php_host))
        .layer(axum::middleware::map_response(no_index))
        .with_state(shared))
}

/// The PHP container runs repository code and there is no login in here, so nothing from its
/// address is answered: otherwise a branch could call back in and read any other state. Loopback is
/// exempt (health check, PHP-FPM on the same machine).
async fn refuse_php_host(
    State(app): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
    next: Next,
) -> Response {
    let peer = peer.ip().to_canonical();
    if let Some(addr) = &app.cfg.php_fpm
        && !peer.is_loopback()
        && tokio::net::lookup_host(addr)
            .await
            .is_ok_and(|mut all| all.any(|a| a.ip().to_canonical() == peer))
    {
        tracing::warn!("refused a request from the PHP_FPM host {peer}");
        return page(StatusCode::FORBIDDEN, Msg::Unsupported, &app.cfg.ref_param);
    }
    next.run(req).await
}

async fn no_index(mut res: Response) -> Response {
    let h = res.headers_mut();
    h.insert("x-robots-tag", HeaderValue::from_static("noindex, nofollow"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

async fn handle(State(app): State<Shared>, ConnectInfo(peer): ConnectInfo<SocketAddr>, req: Request) -> Response {
    let (head, body) = req.into_parts();
    let (method, uri, headers) = (head.method, head.uri, head.headers);
    let read_only = method == Method::GET || method == Method::HEAD;
    let unsupported = || page(StatusCode::METHOD_NOT_ALLOWED, Msg::Unsupported, &app.cfg.ref_param);
    // everything but GET and HEAD only makes sense for a PHP script
    if !read_only && app.cfg.php_fpm.is_none() {
        return unsupported();
    }
    let query = uri.query().unwrap_or("");
    let pairs: Vec<(String, String)> = form_urlencoded::parse(query.as_bytes()).into_owned().collect();
    if let Some((_, value)) = pairs.iter().find(|(k, _)| *k == app.cfg.ref_param) {
        if !read_only {
            return unsupported();
        }
        return select(&app, uri.path(), &pairs, value).await;
    }
    let cookie = selection_from_cookie(&headers, &app.cfg.cookie_name);
    let sha = match app.repo.stand_for(cookie.as_ref()).await {
        Ok(s) => s,
        Err(e) => {
            // the notice is shown once: the next visit gets the default state. A style sheet or
            // image of the old page must not use it up before a page was asked for.
            let forget = matches!(e, Error::Gone)
                && headers
                    .get("sec-fetch-dest")
                    .is_none_or(|d| d == "document" || d == "iframe");
            let mut res = error_page(e, &app.cfg.ref_param);
            if forget && let Ok(c) = HeaderValue::from_str(&clear_cookie(&app.cfg.cookie_name)) {
                res.headers_mut().insert(header::SET_COOKIE, c);
            }
            return res;
        }
    };
    let (file, docroot, is_dir) = match find_file(&app, &sha, uri.path()) {
        Ok(found) => found,
        Err(msg) => return page(StatusCode::NOT_FOUND, msg, &app.cfg.ref_param),
    };
    // as usual web servers do: otherwise relative links of an index page resolve one level too high
    if is_dir && !uri.path().ends_with('/') {
        return add_slash(&uri, read_only);
    }
    match (&app.cfg.php_fpm, Kind::of(&file)) {
        (Some(addr), Kind::Php) => {
            let Ok(body) = axum::body::to_bytes(body, MAX_BODY).await else {
                return page(StatusCode::PAYLOAD_TOO_LARGE, Msg::Unsupported, &app.cfg.ref_param);
            };
            let script = php::Script {
                file: &file,
                docroot: &docroot,
            };
            let incoming = php::Incoming {
                method: &method,
                uri: &uri,
                headers: &headers,
                peer,
                body,
                preview_cookie: &app.cfg.cookie_name,
                hide_cookies: &app.cfg.php_hide_cookies,
                hide_headers: &app.cfg.php_hide_headers,
            };
            match php::run(addr, script, incoming).await {
                Some(res) => res,
                None => error_page(Error::Unavailable, &app.cfg.ref_param),
            }
        }
        (None, Kind::Php) => page(StatusCode::NOT_FOUND, Msg::PhpDisabled, &app.cfg.ref_param),
        (_, Kind::PhpLike) => page(StatusCode::NOT_FOUND, Msg::MissingPage, &app.cfg.ref_param),
        (_, Kind::Static) if !read_only => unsupported(),
        (_, Kind::Static) => serve_file(&app, &file, method == Method::HEAD).await,
    }
}

enum Kind {
    /// `*.php`: runs in PHP-FPM
    Php,
    /// other PHP endings: never run and never shown
    PhpLike,
    Static,
}

impl Kind {
    fn of(file: &Path) -> Kind {
        let ext = file.extension().and_then(|e| e.to_str()).unwrap_or("");
        let lower = ext.to_ascii_lowercase();
        if ext == "php" {
            Kind::Php
        } else if lower.starts_with("php") || matches!(lower.as_str(), "phtml" | "phar" | "pht") {
            Kind::PhpLike
        } else {
            Kind::Static
        }
    }
}

/// The file of the stand that the URL path names, plus the document root, both canonical, and
/// whether the path named a folder (the file is then its index). The file must stay inside the
/// stand (no symlink out of it).
fn find_file(app: &App, sha: &str, raw_path: &str) -> Result<(PathBuf, PathBuf, bool), Msg> {
    let root = app.repo.stand_dir(sha);
    let mut file = resolve_path(&root, &app.cfg.docroot_subdir, raw_path).ok_or(Msg::MissingPage)?;
    let is_dir = file.is_dir();
    if is_dir {
        let index_php = file.join("index.php");
        let index_html = file.join("index.html");
        file = if index_php.is_file() && (app.cfg.php_fpm.is_some() || !index_html.is_file()) {
            index_php
        } else {
            index_html
        };
    }
    let real_root = std::fs::canonicalize(&root).map_err(|_| Msg::MissingPage)?;
    let real = std::fs::canonicalize(&file).map_err(|_| Msg::MissingPage)?;
    let docroot = std::fs::canonicalize(root.join(&app.cfg.docroot_subdir)).map_err(|_| Msg::MissingPage)?;
    if !real.starts_with(&real_root) || !docroot.starts_with(&real_root) || !real.is_file() {
        return Err(Msg::MissingPage);
    }
    Ok((real, docroot, is_dir))
}

/// Redirects to the same path with `/`, never to another host (`//host`). Other methods than GET
/// and HEAD keep their method and body.
fn add_slash(uri: &Uri, read_only: bool) -> Response {
    let query = uri.query().map_or(String::new(), |q| format!("?{q}"));
    let location = format!("/{}/{query}", uri.path().trim_start_matches('/'));
    let status = if read_only {
        StatusCode::MOVED_PERMANENTLY
    } else {
        StatusCode::PERMANENT_REDIRECT
    };
    (status, [(header::LOCATION, location)]).into_response()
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
        RefInput::Clear => clear_cookie(name),
        input => match app.repo.select(&input).await {
            Ok(selection) => {
                let value = selection.cookie_value();
                format!("{name}={value}; Path=/; Max-Age=86400; HttpOnly; Secure; SameSite=Lax")
            }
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

fn clear_cookie(name: &str) -> String {
    format!("{name}=; Path=/; Max-Age=0; HttpOnly; Secure; SameSite=Lax")
}

fn selection_from_cookie(headers: &HeaderMap, name: &str) -> Option<Selection> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|p| p.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .and_then(|(_, v)| Selection::from_cookie(v))
}

async fn serve_file(app: &App, real: &Path, head: bool) -> Response {
    // streamed: files of any size, no memory per download
    let Ok((file, len)) = open(real).await else {
        return page(StatusCode::NOT_FOUND, Msg::MissingPage, &app.cfg.ref_param);
    };
    let mime = mime_guess::from_path(real).first_or_octet_stream();
    let ct = if mime.type_() == "text" {
        format!("{mime}; charset=utf-8")
    } else {
        mime.to_string()
    };
    let body = if head {
        Body::empty()
    } else {
        Body::from_stream(ReaderStream::new(file))
    };
    let mut res = Response::new(body);
    let h = res.headers_mut();
    if let Ok(v) = HeaderValue::from_str(&ct) {
        h.insert(header::CONTENT_TYPE, v);
    }
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
    res
}

async fn open(path: &Path) -> std::io::Result<(tokio::fs::File, u64)> {
    let file = tokio::fs::File::open(path).await?;
    let len = file.metadata().await?.len();
    Ok((file, len))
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
        Error::Gone => page(StatusCode::NOT_FOUND, Msg::GoneRef, param),
        Error::Unreachable => page(StatusCode::SERVICE_UNAVAILABLE, Msg::Unreachable, param),
        Error::Full | Error::Unavailable => page(StatusCode::SERVICE_UNAVAILABLE, Msg::Unavailable, param),
    }
}

enum Msg {
    InvalidRef,
    UnknownRef,
    GoneRef,
    MissingPage,
    Unavailable,
    Unreachable,
    Unsupported,
    PhpDisabled,
}

/// Fixed, neutral pages: never a path, a token or Git output. Each one names the way back.
fn page(status: StatusCode, msg: Msg, param: &str) -> Response {
    let text = match msg {
        Msg::InvalidRef => "This is not a valid branch, pull request or commit.",
        Msg::UnknownRef => "This branch, pull request or commit does not exist (or is not reachable from a branch).",
        Msg::GoneRef => {
            "The state you selected is no longer available: its branch or pull request was deleted, renamed or rewritten."
        }
        Msg::MissingPage => "This page does not exist in the selected state.",
        Msg::Unavailable => "This preview is not available right now. Please try again later.",
        Msg::Unreachable => {
            "The repository cannot be reached right now, so your latest push cannot be shown. Please try again later."
        }
        Msg::Unsupported => "This request is not supported.",
        Msg::PhpDisabled => "This is a PHP page, and PHP is not enabled for this preview.",
    };
    // the parameter name comes from the configuration, keep it out of the markup anyway
    let param: String = param
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    let html = format!(
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <meta name=\"color-scheme\" content=\"light dark\"><title>Preview</title>\
         <style>body{{margin:24px;font:17px/1.5 system-ui,sans-serif}}a{{padding:12px 0}}</style>\
         <p>{text}</p><p>Back to the default state: <a href=\"/?{param}=-\">/?{param}=-</a></p></html>"
    );
    (status, [(header::CONTENT_TYPE, "text/html; charset=utf-8")], html).into_response()
}
