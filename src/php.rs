//! Runs one PHP script of a stand in the PHP-FPM container and turns its CGI answer into HTTP.
//! Both containers see the stands under the same path.
use crate::fastcgi;
use axum::{
    body::{Body, Bytes},
    http::{HeaderMap, HeaderName, HeaderValue, Method, Response, StatusCode, Uri, header},
};
use std::net::SocketAddr;
use std::path::Path;

pub struct Script<'a> {
    /// canonical path of the script, below `docroot`
    pub file: &'a Path,
    /// canonical document root
    pub docroot: &'a Path,
}

pub struct Incoming<'a> {
    pub method: &'a Method,
    pub uri: &'a Uri,
    pub headers: &'a HeaderMap,
    pub peer: SocketAddr,
    pub body: Bytes,
    /// cookie of git-preview itself, never passed on
    pub preview_cookie: &'a str,
    /// name prefixes of further cookies that are not passed on (logins of a reverse proxy)
    pub hide_cookies: &'a [String],
    /// lowercase name prefixes of request headers that are not passed on (same reason)
    pub hide_headers: &'a [String],
}

/// `None` if PHP-FPM cannot be reached or answers with garbage (details only in the log).
pub async fn run(addr: &str, script: Script<'_>, req: Incoming<'_>) -> Option<Response<Body>> {
    let params = params(&script, &req);
    let out = match fastcgi::request(addr, &params, &req.body).await {
        Ok(o) => o,
        Err(e) => {
            tracing::warn!("PHP request failed: {e}");
            return None;
        }
    };
    if !out.stderr.is_empty() {
        let text: String = String::from_utf8_lossy(&out.stderr).chars().take(2000).collect();
        tracing::warn!("PHP: {text}");
    }
    response(out.stdout, req.method == Method::HEAD)
}

fn params(script: &Script, req: &Incoming) -> Vec<(String, Vec<u8>)> {
    let path = |p: &Path| p.as_os_str().as_encoded_bytes().to_vec();
    let relative = script.file.strip_prefix(script.docroot).unwrap_or(script.file);
    let script_name = format!("/{}", relative.to_string_lossy());
    let host = req.headers.get(header::HOST).and_then(|v| v.to_str().ok());
    let https = req.headers.get("x-forwarded-proto").is_some_and(|v| v == "https");
    let mut p: Vec<(String, Vec<u8>)> = [
        ("GATEWAY_INTERFACE", "CGI/1.1"),
        ("SERVER_SOFTWARE", "git-preview"),
        ("SERVER_PROTOCOL", "HTTP/1.1"),
        ("REDIRECT_STATUS", "200"),
        ("REQUEST_METHOD", req.method.as_str()),
        ("REQUEST_URI", req.uri.path_and_query().map_or("/", |v| v.as_str())),
        ("QUERY_STRING", req.uri.query().unwrap_or("")),
        ("DOCUMENT_URI", &script_name),
        ("SCRIPT_NAME", &script_name),
        ("PHP_SELF", &script_name),
        (
            "SERVER_NAME",
            host.map_or("localhost", |h| h.split(':').next().unwrap_or(h)),
        ),
        ("SERVER_PORT", if https { "443" } else { "80" }),
        ("HTTPS", if https { "on" } else { "" }),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.as_bytes().to_vec()))
    .collect();
    p.push(("SCRIPT_FILENAME".into(), path(script.file)));
    p.push(("DOCUMENT_ROOT".into(), path(script.docroot)));
    p.push(("REMOTE_ADDR".into(), req.peer.ip().to_string().into_bytes()));
    p.push(("CONTENT_LENGTH".into(), req.body.len().to_string().into_bytes()));
    if let Some(ct) = req.headers.get(header::CONTENT_TYPE) {
        p.push(("CONTENT_TYPE".into(), ct.as_bytes().to_vec()));
    }
    for name in req.headers.keys() {
        // `Proxy` would become HTTP_PROXY (httpoxy); content headers are set above
        if matches!(name.as_str(), "proxy" | "content-type" | "content-length")
            || name.as_str().contains('_')
            || req.hide_headers.iter().any(|p| name.as_str().starts_with(p.as_str()))
        {
            continue;
        }
        let values: Vec<&[u8]> = req
            .headers
            .get_all(name)
            .iter()
            .map(HeaderValue::as_bytes)
            // the login of the reverse proxy in front must not reach the previewed code
            .filter(|v| name != header::AUTHORIZATION || !v.to_ascii_lowercase().starts_with(b"basic "))
            .collect();
        if values.is_empty() {
            continue;
        }
        let value = if name == header::COOKIE {
            cookies(&values, req)
        } else {
            values.join(&b", "[..])
        };
        if value.is_empty() && name == header::COOKIE {
            continue;
        }
        let key = format!("HTTP_{}", name.as_str().to_ascii_uppercase().replace('-', "_"));
        p.push((key, value));
    }
    p
}

/// The cookies of the application: without the one of git-preview and without the login of the
/// reverse proxy, which the previewed code could otherwise take over.
fn cookies(values: &[&[u8]], req: &Incoming) -> Vec<u8> {
    values
        .iter()
        .flat_map(|v| v.split(|b| *b == b';'))
        .map(<[u8]>::trim_ascii)
        .filter(|pair| {
            let name = pair.split(|b| *b == b'=').next().unwrap_or_default().trim_ascii();
            !pair.is_empty()
                && name != req.preview_cookie.as_bytes()
                && !req.hide_cookies.iter().any(|p| name.starts_with(p.as_bytes()))
        })
        .collect::<Vec<_>>()
        .join(&b"; "[..])
}

/// CGI answer: header lines, an empty line, the body.
fn response(stdout: Vec<u8>, head: bool) -> Option<Response<Body>> {
    let (end, start) = stdout
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|i| (i, i + 4))
        .or_else(|| stdout.windows(2).position(|w| w == b"\n\n").map(|i| (i, i + 2)))?;
    let mut status = None;
    let mut headers = HeaderMap::new();
    for line in stdout[..end].split(|b| *b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let colon = line.iter().position(|b| *b == b':')?;
        let name = HeaderName::from_bytes(&line[..colon]).ok()?;
        let value = HeaderValue::from_bytes(line[colon + 1..].trim_ascii()).ok()?;
        if name == "status" {
            let code = value.to_str().ok()?.split(' ').next()?.parse().ok()?;
            status = Some(StatusCode::from_u16(code).ok()?);
        } else if ![header::CONNECTION, header::TRANSFER_ENCODING, header::CONTENT_LENGTH].contains(&name) {
            headers.append(name, value);
        }
    }
    let status = status.unwrap_or(if headers.contains_key(header::LOCATION) {
        StatusCode::FOUND
    } else {
        StatusCode::OK
    });
    let body = if head {
        Body::empty()
    } else {
        Body::from(stdout[start..].to_vec())
    };
    let mut res = Response::new(body);
    *res.status_mut() = status;
    *res.headers_mut() = headers;
    Some(res)
}
