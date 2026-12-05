//! End-to-end: the real binary as a process against a local `file://` remote.
use reqwest::header::{COOKIE, LOCATION, SET_COOKIE};
use reqwest::{Client, StatusCode, redirect::Policy};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .expect("git");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn write(dir: &Path, rel: &str, content: &[u8]) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

/// A bare remote with: main, feat/menu, big (3 MB file) and refs/pull/12/head.
struct Remote {
    _tmp: TempDir,
    url: String,
    work: PathBuf,
    main: String,
    feat: String,
    pr: String,
    big: String,
}

impl Remote {
    fn new() -> Remote {
        let tmp = TempDir::new().unwrap();
        let bare = tmp.path().join("remote.git");
        let work = tmp.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        git(
            tmp.path(),
            &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()],
        );
        git(&bare, &["config", "uploadpack.allowFilter", "true"]);
        git(&bare, &["config", "uploadpack.allowAnySHA1InWant", "true"]);
        git(&work, &["init", "-q", "-b", "main"]);
        git(&work, &["remote", "add", "origin", bare.to_str().unwrap()]);

        write(&work, "index.html", b"<h1>main v1</h1>");
        write(&work, "sub/page.html", b"<p>sub page main</p>");
        write(&work, "style.css", b"body{}");
        git(&work, &["add", "."]);
        git(&work, &["commit", "-q", "-m", "main v1"]);
        let main = git(&work, &["rev-parse", "HEAD"]);

        git(&work, &["checkout", "-q", "-b", "feat/menu"]);
        write(&work, "index.html", b"<h1>feat menu</h1>");
        git(&work, &["commit", "-q", "-am", "feat"]);
        let feat = git(&work, &["rev-parse", "HEAD"]);

        git(&work, &["checkout", "-q", "-b", "pr12", "main"]);
        write(&work, "index.html", b"<h1>pr 12</h1>");
        git(&work, &["commit", "-q", "-am", "pr"]);
        let pr = git(&work, &["rev-parse", "HEAD"]);

        git(&work, &["checkout", "-q", "-b", "big", "main"]);
        // 3 MB of pseudo-random bytes
        let mut x: u32 = 1;
        let data: Vec<u8> = (0..3 * 1024 * 1024)
            .map(|_| {
                x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                (x >> 16) as u8
            })
            .collect();
        write(&work, "big.bin", &data);
        git(&work, &["add", "big.bin"]);
        git(&work, &["commit", "-q", "-m", "big"]);
        let big = git(&work, &["rev-parse", "HEAD"]);

        git(&work, &["push", "-q", "origin", "main", "feat/menu", "big"]);
        git(&work, &["push", "-q", "origin", "pr12:refs/pull/12/head"]);
        Remote {
            url: format!("file://{}", bare.display()),
            _tmp: tmp,
            work,
            main,
            feat,
            pr,
            big,
        }
    }
}

struct Server {
    child: Child,
    base: String,
    data: TempDir,
    client: Client,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    async fn start(remote: &Remote, extra: &[(&str, &str)]) -> Server {
        let data = TempDir::new().unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_git-preview"));
        cmd.env("REPO_URL", &remote.url)
            .env("DATA_DIR", data.path())
            .env("LISTEN", format!("127.0.0.1:{port}"))
            .env("FETCH_INTERVAL_SECS", "0")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .stdout(Stdio::null())
            .stderr(Stdio::inherit());
        for (k, v) in extra {
            cmd.env(k, v);
        }
        let child = cmd.spawn().expect("start git-preview");
        let client = Client::builder().redirect(Policy::none()).build().unwrap();
        let base = format!("http://127.0.0.1:{port}");
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Ok(r) = client.get(format!("{base}/_preview/health")).send().await
                && r.status() == StatusCode::OK
            {
                break;
            }
            assert!(Instant::now() < deadline, "server did not come up");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Server {
            child,
            base,
            data,
            client,
        }
    }

    async fn get(&self, path: &str, cookie: Option<&str>) -> reqwest::Response {
        let mut req = self.client.get(format!("{}{}", self.base, path));
        if let Some(c) = cookie {
            req = req.header(COOKIE, c);
        }
        req.send().await.unwrap()
    }

    /// `?git=` → returns the cookie pair `name=value` after checking the redirect.
    async fn select(&self, value: &str) -> String {
        let r = self.get(&format!("/?git={value}"), None).await;
        assert_eq!(r.status(), StatusCode::FOUND, "select {value}");
        assert_eq!(r.headers()[LOCATION], "/");
        let sc = r.headers()[SET_COOKIE].to_str().unwrap().to_string();
        sc.split(';').next().unwrap().to_string()
    }

    fn stands(&self) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(self.data.path().join("stands"))
            .map(|d| {
                d.map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        v
    }
}

async fn body(r: reqwest::Response) -> String {
    r.text().await.unwrap()
}

#[tokio::test]
async fn default_ref_without_cookie_serves_main_from_blobless_clone_and_worktree() {
    let remote = Remote::new();
    let s = Server::start(&remote, &[]).await;
    let r = s.get("/", None).await;
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(r.headers()["x-robots-tag"], "noindex, nofollow");
    assert_eq!(r.headers()["cache-control"], "no-store");
    assert!(r.headers()["content-type"].to_str().unwrap().starts_with("text/html"));
    assert!(body(r).await.contains("main v1"));
    let r = s.get("/style.css", None).await;
    assert!(r.headers()["content-type"].to_str().unwrap().starts_with("text/css"));

    // blobless bare clone, one worktree per stand named by the full commit id
    let repo = s.data.path().join("repo.git");
    assert_eq!(git(&repo, &["rev-parse", "--is-bare-repository"]), "true");
    assert_eq!(git(&repo, &["config", "remote.origin.partialclonefilter"]), "blob:none");
    assert_eq!(s.stands(), vec![remote.main.clone()]);
    assert!(
        s.data.path().join("stands").join(&remote.main).join(".git").is_file(),
        "worktree"
    );
    let wt = git(&repo, &["worktree", "list", "--porcelain"]);
    assert!(wt.contains(&remote.main), "{wt}");
    // the big blob was never fetched
    let objs = git(
        &repo,
        &[
            "cat-file",
            "--batch-all-objects",
            "--batch-check=%(objecttype) %(objectsize)",
        ],
    );
    assert!(
        !objs.lines().any(|l| l.starts_with("blob 3145728")),
        "big blob must stay remote"
    );

    let r = s.get("/robots.txt", None).await;
    assert_eq!(body(r).await, "User-agent: *\nDisallow: /\n");
}

#[tokio::test]
async fn git_param_sets_cookie_redirects_and_serves_selected_stand() {
    let remote = Remote::new();
    let s = Server::start(&remote, &[]).await;

    let r = s.get("/?git=feat%2Fmenu", None).await;
    assert_eq!(r.status(), StatusCode::FOUND);
    assert_eq!(r.headers()[LOCATION], "/");
    let sc = r.headers()[SET_COOKIE].to_str().unwrap();
    assert!(sc.starts_with(&format!("preview_ref={}", remote.feat)), "{sc}");
    for attr in ["HttpOnly", "Secure", "SameSite=Lax", "Path=/", "Max-Age=86400"] {
        assert!(sc.contains(attr), "{attr} missing in {sc}");
    }
    let feat = format!("preview_ref={}", remote.feat);
    assert!(body(s.get("/", Some(&feat)).await).await.contains("feat menu"));
    // without cookie still main
    assert!(body(s.get("/", None).await).await.contains("main v1"));

    // switch to the pull request, then to a short commit id
    let pr = s.select("pr-12").await;
    assert_eq!(pr, format!("preview_ref={}", remote.pr));
    assert!(body(s.get("/", Some(&pr)).await).await.contains("pr 12"));
    let short = s.select(&remote.feat[..7]).await;
    assert_eq!(short, feat);
    // branch whose name looks like a commit: explicit prefix
    let b = s.select("branch:feat%2Fmenu").await;
    assert_eq!(b, feat);

    // other pages of the stand, same cookie
    assert!(
        body(s.get("/sub/page.html", Some(&pr)).await)
            .await
            .contains("sub page main")
    );

    // clear the cookie
    let r = s.get("/?git=-", None).await;
    assert_eq!(r.status(), StatusCode::FOUND);
    let sc = r.headers()[SET_COOKIE].to_str().unwrap();
    assert!(sc.starts_with("preview_ref=;") && sc.contains("Max-Age=0"), "{sc}");
}

#[tokio::test]
async fn redirect_keeps_path_and_other_params() {
    let remote = Remote::new();
    let s = Server::start(&remote, &[("REF_PARAM", "ref"), ("COOKIE_NAME", "pv")]).await;
    let r = s.get("/sub/page.html?a=1&ref=pr-12&b=x%20y", None).await;
    assert_eq!(r.status(), StatusCode::FOUND);
    assert_eq!(r.headers()[LOCATION], "/sub/page.html?a=1&b=x+y");
    assert!(
        r.headers()[SET_COOKIE]
            .to_str()
            .unwrap()
            .starts_with(&format!("pv={}", remote.pr))
    );
    // never an open redirect to another host
    let r = s.get("//evil.example.com/?ref=pr-12", None).await;
    assert_eq!(r.status(), StatusCode::FOUND);
    assert_eq!(r.headers()[LOCATION], "/");
}

#[tokio::test]
async fn invalid_unknown_refs_and_paths_get_neutral_pages() {
    let remote = Remote::new();
    let s = Server::start(&remote, &[]).await;
    let data = s.data.path().to_string_lossy().into_owned();
    for (q, status) in [
        ("..%2Fetc", StatusCode::BAD_REQUEST),
        ("-rf", StatusCode::BAD_REQUEST),
        ("a%0Ab", StatusCode::BAD_REQUEST),
        ("nope", StatusCode::NOT_FOUND),
        ("pr-999", StatusCode::NOT_FOUND),
        ("0000000", StatusCode::NOT_FOUND),
    ] {
        let r = s.get(&format!("/?git={q}"), None).await;
        assert_eq!(r.status(), status, "?git={q}");
        assert!(r.headers().get(SET_COOKIE).is_none());
        let b = body(r).await;
        assert!(
            !b.contains(&data) && !b.contains("fatal") && !b.contains("file://"),
            "{b}"
        );
    }
    // garbage cookie falls back to the default ref
    let r = s.get("/", Some("preview_ref=../../etc")).await;
    assert!(body(r).await.contains("main v1"));
    // traversal and missing files
    for p in [
        "/%2e%2e/%2e%2e/etc/passwd",
        "/..%2fCargo.toml",
        "/missing.html",
        "/.git/config",
    ] {
        let r = s.get(p, None).await;
        assert!(
            r.status() == StatusCode::NOT_FOUND || r.status() == StatusCode::BAD_REQUEST,
            "{p}: {}",
            r.status()
        );
    }
    // the pages say what is wrong and how to get back
    let unknown = body(s.get("/?git=nope", None).await).await;
    assert!(
        unknown.contains("This branch, pull request or commit does not exist"),
        "{unknown}"
    );
    assert!(unknown.contains("?git=-"), "{unknown}");
    let invalid = body(s.get("/?git=-rf", None).await).await;
    assert!(
        invalid.contains("not a valid branch, pull request or commit"),
        "{invalid}"
    );
    assert!(invalid.contains("?git=-"), "{invalid}");
    let missing = body(s.get("/missing.html", None).await).await;
    assert!(
        missing.contains("This page does not exist in the selected state"),
        "{missing}"
    );
    assert!(missing.contains("href=\"/?git=-\""), "{missing}");
    assert!(
        !missing.contains("branch, pull request or commit does not exist"),
        "{missing}"
    );
}

#[tokio::test]
async fn new_push_is_picked_up_on_next_selection() {
    let remote = Remote::new();
    let s = Server::start(&remote, &[]).await;
    let first = s.select("feat%2Fmenu").await;
    git(&remote.work, &["checkout", "-q", "feat/menu"]);
    write(&remote.work, "index.html", b"<h1>feat menu v2</h1>");
    git(&remote.work, &["commit", "-q", "-am", "feat v2"]);
    git(&remote.work, &["push", "-q", "origin", "feat/menu"]);
    let second = s.select("feat%2Fmenu").await;
    assert_ne!(first, second);
    assert!(body(s.get("/", Some(&second)).await).await.contains("feat menu v2"));
    // the old link still shows the old stand
    assert!(
        body(s.get("/", Some(&first)).await)
            .await
            .contains("<h1>feat menu</h1>")
    );
}

#[tokio::test]
async fn max_refs_evicts_least_recently_used_but_keeps_default() {
    let remote = Remote::new();
    let s = Server::start(&remote, &[("MAX_REFS", "2")]).await;
    s.get("/", None).await; // main
    let feat = s.select("feat%2Fmenu").await;
    s.select("pr-12").await;
    let mut want = vec![remote.main.clone(), remote.pr.clone()];
    want.sort();
    assert_eq!(s.stands(), want, "feat evicted, main kept");
    // an evicted stand comes back when its cookie is used again
    assert!(body(s.get("/", Some(&feat)).await).await.contains("feat menu"));
    assert!(s.stands().contains(&remote.feat));
    assert_eq!(s.stands().len(), 2);
}

#[tokio::test]
async fn cleanup_days_removes_stands_without_access() {
    let remote = Remote::new();
    let s = Server::start(&remote, &[("CLEANUP_DAYS", "0")]).await;
    s.select("feat%2Fmenu").await;
    assert!(s.stands().contains(&remote.feat));
    tokio::time::sleep(Duration::from_millis(1100)).await;
    s.select("pr-12").await;
    let st = s.stands();
    assert!(!st.contains(&remote.feat), "feat not accessed → removed: {st:?}");
    assert!(st.contains(&remote.pr) && st.contains(&remote.main), "{st:?}");
}

#[tokio::test]
async fn max_disk_rejects_stand_that_does_not_fit() {
    let remote = Remote::new();
    let s = Server::start(&remote, &[("MAX_DISK_MB", "2")]).await;
    s.get("/", None).await;
    let r = s.get("/?git=big", None).await;
    assert_eq!(r.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(r.headers().get(SET_COOKIE).is_none());
    assert!(!s.stands().contains(&remote.big), "rejected stand removed");
    assert!(body(s.get("/", None).await).await.contains("main v1"));
}
