//! End-to-end: the real binary as a process against a local `file://` remote.
use reqwest::header::{COOKIE, LOCATION, SET_COOKIE};
use reqwest::{Client, StatusCode, redirect::Policy};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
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

impl Remote {
    /// Commits `index.html` on `branch` and pushes it.
    fn push(&self, branch: &str, index: &str) -> String {
        git(&self.work, &["checkout", "-q", branch]);
        write(&self.work, "index.html", index.as_bytes());
        git(&self.work, &["commit", "-q", "-am", "next"]);
        git(&self.work, &["push", "-q", "origin", branch]);
        git(&self.work, &["rev-parse", "HEAD"])
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

struct Server {
    child: Child,
    base: String,
    data: TempDir,
    logs: TempDir,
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
        Server::start_url(&remote.url, extra).await
    }

    async fn start_url(url: &str, extra: &[(&str, &str)]) -> Server {
        let data = TempDir::new().unwrap();
        let logs = TempDir::new().unwrap();
        let log = std::fs::File::create(logs.path().join("server.log")).unwrap();
        let port = free_port();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_git-preview"));
        cmd.env("REPO_URL", url)
            .env("DATA_DIR", data.path())
            // LISTEN_IP is for the tests only, the program does not read it
            .env(
                "LISTEN",
                format!(
                    "{}:{port}",
                    extra.iter().find(|e| e.0 == "LISTEN_IP").map_or("127.0.0.1", |e| e.1)
                ),
            )
            .env("FETCH_INTERVAL_SECS", "0")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .stdout(log.try_clone().unwrap())
            .stderr(log);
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
            logs,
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

    /// Everything the process wrote to stdout and stderr.
    fn log(&self) -> String {
        std::fs::read_to_string(self.logs.path().join("server.log")).unwrap()
    }

    fn file(&self, sha: &str, rel: &str) -> PathBuf {
        self.data.path().join("stands").join(sha).join(rel)
    }

    /// Blobs in the shared file store.
    fn store(&self) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(self.data.path().join("stands/.store"))
            .map(|d| {
                d.map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        v
    }

    fn stands(&self) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(self.data.path().join("stands"))
            .map(|d| {
                d.map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                    .filter(|n| !n.starts_with('.'))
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
async fn default_ref_without_cookie_serves_main_from_blobless_clone() {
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

    // blobless bare clone, one directory per stand named by the full commit id, no git worktree
    let repo = s.data.path().join("repo.git");
    assert_eq!(git(&repo, &["rev-parse", "--is-bare-repository"]), "true");
    assert_eq!(git(&repo, &["config", "remote.origin.partialclonefilter"]), "blob:none");
    assert_eq!(s.stands(), vec![remote.main.clone()]);
    assert!(
        !s.data.path().join("stands").join(&remote.main).join(".git").exists(),
        "plain directory, no worktree"
    );
    assert!(!repo.join("worktrees").exists(), "no git worktree");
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
    assert!(sc.starts_with("preview_ref=branch:feat/menu;"), "{sc}");
    for attr in ["HttpOnly", "Secure", "SameSite=Lax", "Path=/", "Max-Age=86400"] {
        assert!(sc.contains(attr), "{attr} missing in {sc}");
    }
    let feat = "preview_ref=branch:feat/menu".to_string();
    assert!(body(s.get("/", Some(&feat)).await).await.contains("feat menu"));
    // without cookie still main
    assert!(body(s.get("/", None).await).await.contains("main v1"));

    // switch to the pull request, then to a short commit id
    let pr = s.select("pr-12").await;
    assert_eq!(pr, format!("preview_ref={}", remote.pr));
    assert!(body(s.get("/", Some(&pr)).await).await.contains("pr 12"));
    let short = s.select(&remote.feat[..7]).await;
    assert_eq!(short, format!("preview_ref={}", remote.feat));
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
    // the pages are readable on a phone and follow the system's light or dark setting
    for path in ["/?git=-rf", "/?git=nope", "/missing.html"] {
        let b = body(s.get(path, None).await).await;
        for tag in [
            "<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">",
            "<meta name=\"color-scheme\" content=\"light dark\">",
        ] {
            assert!(b.contains(tag), "{path}: {tag} missing in {b}");
        }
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
async fn branch_link_follows_new_pushes_and_commit_link_stays() {
    let remote = Remote::new();
    let s = Server::start(&remote, &[]).await;
    let plain = s.select("feat%2Fmenu").await;
    let prefixed = s.select("branch:feat%2Fmenu").await;
    let commit = s.select(&remote.feat).await;
    let pr = s.select("pr-12").await;
    for (i, version) in ["feat menu v2", "feat menu v3"].iter().enumerate() {
        remote.push("feat/menu", &format!("<h1>{version}</h1>"));
        // same cookie, no new ?git=
        for c in [&plain, &prefixed] {
            assert!(body(s.get("/", Some(c)).await).await.contains(version), "push {i}: {c}");
        }
        assert_eq!(body(s.get("/", Some(&commit)).await).await, "<h1>feat menu</h1>");
        assert_eq!(body(s.get("/", Some(&pr)).await).await, "<h1>pr 12</h1>");
    }
}

#[tokio::test]
async fn branch_link_follows_with_the_next_fetch_round_also_when_another_request_fetched() {
    let remote = Remote::new();
    let s = Server::start(&remote, &[("FETCH_INTERVAL_SECS", "5")]).await;
    let feat = s.select("feat%2Fmenu").await;
    assert_eq!(body(s.get("/", Some(&feat)).await).await, "<h1>feat menu</h1>");
    assert_eq!(body(s.get("/", None).await).await, "<h1>main v1</h1>");
    remote.push("feat/menu", "<h1>feat menu v2</h1>");
    remote.push("main", "<h1>main v2</h1>");
    // inside the fetch interval nothing is asked
    assert_eq!(body(s.get("/", Some(&feat)).await).await, "<h1>feat menu</h1>");
    tokio::time::sleep(Duration::from_millis(5100)).await;
    // somebody else's ?git= does the fetch: followers and visitors without cookie still move on
    s.select("pr-12").await;
    assert_eq!(body(s.get("/", Some(&feat)).await).await, "<h1>feat menu v2</h1>");
    assert_eq!(body(s.get("/", None).await).await, "<h1>main v2</h1>");
}

#[tokio::test]
async fn rewritten_branch_is_followed() {
    let remote = Remote::new();
    let s = Server::start(&remote, &[]).await;
    let feat = s.select("feat%2Fmenu").await;
    git(&remote.work, &["checkout", "-q", "-B", "feat/menu", &remote.main]);
    write(&remote.work, "index.html", b"<h1>rewritten</h1>");
    git(&remote.work, &["commit", "-q", "-am", "rewritten"]);
    git(&remote.work, &["push", "-q", "-f", "origin", "feat/menu"]);
    assert_eq!(body(s.get("/", Some(&feat)).await).await, "<h1>rewritten</h1>");
}

#[tokio::test]
async fn commit_link_still_opens_after_its_branch_was_rewritten_or_deleted() {
    let remote = Remote::new();
    let s = Server::start(&remote, &[]).await;
    let commit = s.select(&remote.feat).await;
    git(&remote.work, &["checkout", "-q", "-B", "feat/menu", &remote.main]);
    write(&remote.work, "index.html", b"<h1>rewritten</h1>");
    git(&remote.work, &["commit", "-q", "-am", "rewritten"]);
    git(&remote.work, &["push", "-q", "-f", "origin", "feat/menu"]);
    for rewritten in [true, false] {
        if !rewritten {
            git(&remote.work, &["push", "-q", "origin", "--delete", "feat/menu"]);
        }
        // somebody else's request fetches: the old commit is on no branch any more
        s.get("/", None).await;
        let repo = s.data.path().join("repo.git");
        assert_eq!(git(&repo, &["for-each-ref", "--contains", &remote.feat]), "");
        // the cookie, and the link opened again by somebody without one, full and short
        assert_eq!(body(s.get("/", Some(&commit)).await).await, "<h1>feat menu</h1>");
        for link in [&remote.feat[..], &remote.feat[..7]] {
            let c = s.select(link).await;
            assert_eq!(c, commit, "rewritten={rewritten} ?git={link}");
            assert_eq!(body(s.get("/", Some(&c)).await).await, "<h1>feat menu</h1>");
        }
    }
    // a commit that never was a stand and is not on a branch or PR stays refused
    let r = s.get(&format!("/?git={}", "0".repeat(40)), None).await;
    assert_eq!(r.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn deleted_branch_gets_a_clear_page_and_a_commit_link_stays() {
    let remote = Remote::new();
    let s = Server::start(&remote, &[]).await;
    let feat = s.select("feat%2Fmenu").await;
    let commit = s.select(&remote.feat).await;
    git(&remote.work, &["push", "-q", "origin", "--delete", "feat/menu"]);
    for p in ["/", "/style.css"] {
        let r = s.get(p, Some(&feat)).await;
        assert_eq!(r.status(), StatusCode::NOT_FOUND, "{p}");
        assert_clears_cookie(&r);
        let b = body(r).await;
        assert!(b.contains("The state you selected is no longer available"), "{b}");
        assert!(b.contains("deleted, renamed or rewritten"), "{b}");
        assert!(b.contains("href=\"/?git=-\""), "{b}");
    }
    assert_eq!(body(s.get("/", Some(&commit)).await).await, "<h1>feat menu</h1>");
    assert_eq!(body(s.get("/", None).await).await, "<h1>main v1</h1>");
    // the branch comes back under the same name: the link works again
    git(&remote.work, &["push", "-q", "origin", "feat/menu"]);
    assert_eq!(body(s.get("/", Some(&feat)).await).await, "<h1>feat menu</h1>");
}

#[tokio::test]
async fn branch_names_with_cookie_delimiters_are_followed() {
    let remote = Remote::new();
    let s = Server::start(&remote, &[]).await;
    git(&remote.work, &["checkout", "-q", "-b", "a;b,c\"d%e=ü", "main"]);
    git(&remote.work, &["push", "-q", "origin", "a;b,c\"d%e=ü"]);
    let c = s.select("a%3Bb%2Cc%22d%25e%3D%C3%BC").await;
    assert_eq!(c, "preview_ref=branch:a%3Bb%2Cc%22d%25e%3D%C3%BC");
    remote.push("a;b,c\"d%e=ü", "<h1>odd v2</h1>");
    assert_eq!(body(s.get("/", Some(&c)).await).await, "<h1>odd v2</h1>");
}

#[tokio::test]
async fn forged_cookies_select_nothing_but_existing_branches() {
    let remote = Remote::new();
    let s = Server::start(&remote, &[]).await;
    for c in [
        "branch:..%2F..%2Fetc",
        "branch:--upload-pack=x",
        "branch:main~1",
        "branch:%FF",
        "branch:",
        "../../etc",
    ] {
        let r = s.get("/", Some(&format!("preview_ref={c}"))).await;
        assert_eq!(body(r).await, "<h1>main v1</h1>", "{c}");
    }
    let r = s.get("/", Some("preview_ref=branch:nope")).await;
    assert_eq!(r.status(), StatusCode::NOT_FOUND);
    let b = body(r).await;
    assert!(!b.contains("nope") && !b.contains("file://"), "{b}");
    assert_eq!(s.stands(), vec![remote.main.clone()]);
}

#[tokio::test]
async fn visitor_without_cookie_does_not_wait_for_another_stand_being_built() {
    let remote = Remote::new();
    let tmp = TempDir::new().unwrap();
    let (gate, started) = (tmp.path().join("gate"), tmp.path().join("started"));
    // the remote answers slowly once the gate file exists
    let hook = tmp.path().join("hook.sh");
    let script = format!(
        "#!/bin/sh\nif [ -e '{}' ]; then touch '{}'; sleep 5; fi\nexec \"$@\"\n",
        gate.display(),
        started.display()
    );
    std::fs::write(&hook, script).unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    let config = tmp.path().join("gitconfig");
    std::fs::write(
        &config,
        format!("[uploadpack]\n\tpackObjectsHook = {}\n", hook.display()),
    )
    .unwrap();
    let env = [
        ("FETCH_INTERVAL_SECS", "3600"),
        ("GIT_CONFIG_GLOBAL", config.to_str().unwrap()),
    ];
    let s = Server::start(&remote, &env).await;
    std::fs::write(&gate, "").unwrap();

    let url = format!("{}/?git=big", s.base);
    let client = s.client.clone();
    let slow = tokio::spawn(async move { client.get(url).send().await.unwrap().status() });
    let deadline = Instant::now() + Duration::from_secs(10);
    while !started.exists() {
        assert!(Instant::now() < deadline, "slow fetch did not start");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let t = Instant::now();
    assert_eq!(body(s.get("/", None).await).await, "<h1>main v1</h1>");
    let waited = t.elapsed();
    assert!(waited < Duration::from_secs(1), "waited {waited:?}");
    assert!(!slow.is_finished(), "the other stand was already built");
    assert_eq!(slow.await.unwrap(), StatusCode::FOUND);
    assert!(s.stands().contains(&remote.big));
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
async fn stands_without_state_entry_are_adopted_at_startup_and_removed() {
    let remote = Remote::new();
    let mut old = Server::start(&remote, &[]).await;
    old.select("feat%2Fmenu").await;
    assert!(old.stands().contains(&remote.feat));
    old.child.kill().unwrap();
    old.child.wait().unwrap();
    std::fs::remove_file(old.data.path().join("state.json")).unwrap();
    let data = old.data.path().to_str().unwrap();
    let s = Server::start(&remote, &[("DATA_DIR", data), ("MAX_REFS", "2")]).await;
    s.select("pr-12").await;
    let st = old.stands();
    assert!(!st.contains(&remote.feat), "feat must give way: {st:?}");
    assert!(st.contains(&remote.pr) && st.contains(&remote.main), "{st:?}");
}

#[tokio::test]
async fn stand_without_state_entry_is_adopted_when_selected_and_removed() {
    let remote = Remote::new();
    let s = Server::start(&remote, &[("MAX_REFS", "2")]).await;
    s.get("/", None).await; // main
    // a directory the running process has no entry for (build cut off before it was recorded)
    write(s.data.path(), &format!("stands/{}/index.html", remote.pr), b"left over");
    s.select("pr-12").await;
    s.select("feat%2Fmenu").await;
    let st = s.stands();
    assert!(!st.contains(&remote.pr), "pr must give way: {st:?}");
    assert!(st.contains(&remote.feat) && st.contains(&remote.main), "{st:?}");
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

// ---------------------------------------------------------------------------------------------
// A repository copy that alone is over MAX_DISK_MB is discarded and fetched again.

/// Commits `mb` MB of its own pseudo-random bytes on a new branch off main and pushes it.
fn heavy_branch(remote: &Remote, name: &str, seed: u32, mb: usize) {
    let mut x = seed;
    let data: Vec<u8> = (0..mb * 1024 * 1024)
        .map(|_| {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (x >> 16) as u8
        })
        .collect();
    git(&remote.work, &["checkout", "-q", "-b", name, "main"]);
    write(&remote.work, "index.html", format!("<h1>{name}</h1>").as_bytes());
    write(&remote.work, "data.bin", &data);
    git(&remote.work, &["add", "."]);
    git(&remote.work, &["commit", "-q", "-m", name]);
    git(&remote.work, &["push", "-q", "origin", name]);
}

fn discards(s: &Server) -> usize {
    s.log().matches("repository copy discarded").count()
}

#[tokio::test]
async fn small_branch_opens_again_after_a_too_big_branch() {
    let remote = Remote::new();
    let s = Server::start(&remote, &[("MAX_DISK_MB", "2")]).await;
    s.get("/", None).await;
    // what a fetch that was cut off would leave
    write(s.data.path(), "repo.git.new/left", &[0; 3 * 1024 * 1024]);
    let r = s.get("/?git=big", None).await;
    assert_eq!(r.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(!s.data.path().join("repo.git.new").exists());
    let feat = s.select("feat%2Fmenu").await;
    assert!(body(s.get("/", Some(&feat)).await).await.contains("feat menu"));
    assert!(git_preview::repo::disk_usage(s.data.path()).await <= 2 * 1024 * 1024);
}

#[tokio::test]
async fn asking_again_for_a_too_big_branch_does_not_fetch_the_copy_again() {
    let remote = Remote::new();
    let s = Server::start(&remote, &[("MAX_DISK_MB", "2")]).await;
    for _ in 0..3 {
        let r = s.get("/?git=big", None).await;
        assert_eq!(r.status(), StatusCode::SERVICE_UNAVAILABLE);
    }
    assert_eq!(discards(&s), 1, "{}", s.log());
    assert!(body(s.get("/", None).await).await.contains("main v1"));
}

#[tokio::test]
async fn copy_grown_by_many_branches_stays_within_the_limit() {
    let remote = Remote::new();
    for i in 1..=6 {
        heavy_branch(&remote, &format!("heavy{i}"), i, 1);
    }
    let s = Server::start(&remote, &[("MAX_DISK_MB", "5")]).await;
    for i in 1..=6 {
        s.select(&format!("heavy{i}")).await;
        let used = git_preview::repo::disk_usage(s.data.path()).await;
        assert!(used <= 5 * 1024 * 1024, "after heavy{i}: {used}");
    }
    assert!(discards(&s) >= 1);
}

#[tokio::test]
async fn limit_too_small_for_the_default_state_does_not_fetch_again_and_again() {
    let remote = Remote::new();
    let s = Server::start(&remote, &[("MAX_DISK_MB", "0")]).await;
    let used = git_preview::repo::disk_usage(s.data.path()).await;
    for value in ["feat%2Fmenu", "pr-12", "big"] {
        let r = s.get(&format!("/?git={value}"), None).await;
        assert_eq!(r.status(), StatusCode::SERVICE_UNAVAILABLE);
    }
    // no file of a state that can never fit is downloaded into the copy
    let now = git_preview::repo::disk_usage(s.data.path()).await;
    assert!(now < used + 1024 * 1024, "{used} -> {now}");
    // once for the default state built at startup, never again
    assert_eq!(discards(&s), 1, "{}", s.log());
    assert!(body(s.get("/", None).await).await.contains("main v1"));
}

#[tokio::test]
async fn copy_is_kept_when_it_cannot_be_fetched_again() {
    let remote = Remote::new();
    // same files as main, so it can be built without the remote
    git(&remote.work, &["checkout", "-q", "-b", "same", "main"]);
    git(&remote.work, &["commit", "-q", "--allow-empty", "-m", "same files"]);
    let same = git(&remote.work, &["rev-parse", "HEAD"]);
    let s = Server::start(&remote, &[("MAX_DISK_MB", "0")]).await;
    git(&remote.work, &["push", "-q", "origin", "same"]);
    s.get("/", None).await; // learns the new branch
    let bare = PathBuf::from(remote.url.trim_start_matches("file://"));
    std::fs::rename(&bare, bare.with_extension("gone")).unwrap();
    // startup used up the one attempt: a restart tries again, now without a remote
    let data = s.data.path().to_str().unwrap();
    let again = Server::start(&remote, &[("MAX_DISK_MB", "0"), ("DATA_DIR", data)]).await;
    let r = again.get(&format!("/?git={same}"), None).await;
    assert_eq!(r.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(body(again.get("/", None).await).await.contains("main v1"));
    assert!(again.log().contains("repository copy kept"), "{}", again.log());
    assert!(!s.data.path().join("repo.git.new").exists());
}

// ---------------------------------------------------------------------------------------------
// Stands are directories of hard links into one shared, read-only file store.

#[tokio::test]
async fn stands_share_unchanged_files_as_read_only_hard_links() {
    let remote = Remote::new();
    let s = Server::start(&remote, &[]).await;
    s.get("/", None).await;
    s.select("feat%2Fmenu").await;
    let meta = |sha: &str, rel: &str| std::fs::metadata(s.file(sha, rel)).unwrap();
    for rel in ["style.css", "sub/page.html"] {
        assert_eq!(meta(&remote.main, rel).ino(), meta(&remote.feat, rel).ino(), "{rel}");
        assert_eq!(meta(&remote.main, rel).nlink(), 3, "{rel}: store and two stands");
    }
    assert_ne!(
        meta(&remote.main, "index.html").ino(),
        meta(&remote.feat, "index.html").ino()
    );
    // a write would change every stand: nobody may write
    assert_eq!(meta(&remote.main, "style.css").mode() & 0o777, 0o444);
}

#[tokio::test]
async fn stand_keeps_executable_bit_symlinks_and_odd_file_names() {
    let remote = Remote::new();
    git(&remote.work, &["checkout", "-q", "-b", "modes", "main"]);
    // same content as style.css, but executable: must not change the mode of the other file
    write(&remote.work, "run.sh", b"body{}");
    std::fs::set_permissions(remote.work.join("run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::os::unix::fs::symlink("sub/page.html", remote.work.join("link.html")).unwrap();
    write(&remote.work, "a b/\u{e4} \"q\".txt", b"odd name");
    git(&remote.work, &["add", "."]);
    git(&remote.work, &["commit", "-q", "-m", "modes"]);
    git(&remote.work, &["push", "-q", "origin", "modes"]);
    let sha = git(&remote.work, &["rev-parse", "HEAD"]);

    let s = Server::start(&remote, &[]).await;
    let c = s.select("modes").await;
    let mode = |rel: &str| std::fs::metadata(s.file(&sha, rel)).unwrap().mode() & 0o777;
    assert_eq!((mode("run.sh"), mode("style.css")), (0o555, 0o444));
    assert_eq!(
        std::fs::read_link(s.file(&sha, "link.html")).unwrap(),
        Path::new("sub/page.html")
    );
    assert!(
        body(s.get("/link.html", Some(&c)).await)
            .await
            .contains("sub page main")
    );
    let r = s.get("/a%20b/%C3%A4%20%22q%22.txt", Some(&c)).await;
    assert_eq!(body(r).await, "odd name");
}

#[tokio::test]
async fn removed_stand_frees_the_files_only_it_used() {
    let remote = Remote::new();
    let blob = |rev: &str| git(&remote.work, &["rev-parse", rev]);
    let s = Server::start(&remote, &[("MAX_REFS", "2")]).await;
    s.select("feat%2Fmenu").await;
    assert!(s.store().contains(&blob("feat/menu:index.html")));
    s.select("pr-12").await; // evicts feat
    let store = s.store();
    assert!(!store.contains(&blob("feat/menu:index.html")), "{store:?}");
    assert!(store.contains(&blob("pr12:index.html")), "{store:?}");
    assert!(store.contains(&blob("main:style.css")), "{store:?}");
}

#[tokio::test]
async fn max_disk_counts_a_file_shared_by_stands_once() {
    let remote = Remote::new();
    // same 3 MB file as `big`, one more page
    git(&remote.work, &["checkout", "-q", "-b", "big2", "big"]);
    write(&remote.work, "more.html", b"more");
    git(&remote.work, &["add", "more.html"]);
    git(&remote.work, &["commit", "-q", "-m", "big2"]);
    git(&remote.work, &["push", "-q", "origin", "big2"]);
    // clone 3 MB + file store 3 MB fit; counting every stand (9 MB) would not
    let s = Server::start(&remote, &[("MAX_DISK_MB", "8")]).await;
    s.select("big").await;
    s.select("big2").await;
    assert_eq!(s.stands().len(), 3, "{:?}", s.stands());
}

#[tokio::test]
async fn files_of_a_stand_are_fetched_in_one_batch() {
    let remote = Remote::new();
    let trace = TempDir::new().unwrap();
    let trace = trace.path().join("trace.log");
    let s = Server::start(&remote, &[("GIT_TRACE", trace.to_str().unwrap())]).await;
    assert!(body(s.get("/", None).await).await.contains("main v1"));
    let log = std::fs::read_to_string(&trace).unwrap();
    // Git's own on-demand fetch would be one request to the remote per file
    assert!(!log.contains("fetch.negotiationAlgorithm=noop fetch"), "{log}");
}

#[tokio::test]
async fn leftovers_of_interrupted_builds_are_removed_at_startup() {
    let remote = Remote::new();
    let data = TempDir::new().unwrap();
    let new = format!("stands/.new-{}-0", remote.main);
    let old = format!("stands/.old-{}", remote.main);
    write(data.path(), &format!("{new}/index.html"), b"half built");
    write(data.path(), &format!("{old}/index.html"), b"half removed");
    // not ours (e.g. the root of a freshly mounted disk): left alone
    write(data.path(), "stands/lost+found", b"keep");
    let s = Server::start(&remote, &[("DATA_DIR", data.path().to_str().unwrap())]).await;
    assert_eq!(body(s.get("/", None).await).await, "<h1>main v1</h1>");
    assert!(!data.path().join(&new).exists());
    assert!(!data.path().join(&old).exists());
    assert!(data.path().join("stands/lost+found").is_file());
}

#[tokio::test]
async fn tree_entry_that_would_leave_the_stand_is_refused() {
    use std::io::Write;
    let remote = Remote::new();
    let bare = PathBuf::from(remote.url.strip_prefix("file://").unwrap());
    let blob = git(&bare, &["rev-parse", "main:style.css"]);
    // a hand-made tree, as only a hostile remote would send it: a file named `..`
    let mut raw = b"100644 ..\0".to_vec();
    raw.extend((0..20).map(|i| u8::from_str_radix(&blob[i * 2..i * 2 + 2], 16).unwrap()));
    let mut child = Command::new("git")
        .current_dir(&bare)
        .args(["hash-object", "-t", "tree", "-w", "--literally", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(&raw).unwrap();
    let out = child.wait_with_output().unwrap();
    let tree = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let commit = git(&bare, &["commit-tree", "-m", "evil", &tree]);
    git(&bare, &["update-ref", "refs/heads/evil", &commit]);

    let s = Server::start(&remote, &[]).await;
    let r = s.get("/?git=evil", None).await;
    assert_eq!(r.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(s.stands(), vec![remote.main.clone()]);
}

// ---------------------------------------------------------------------------------------------
// Private repository: a real smart-HTTP remote (`git http-backend`) behind Basic auth.

const TOKEN: &str = "canary-token-3f9c1d7a5b2e4c60";

fn basic(user: &str, pass: &str) -> String {
    use base64::Engine;
    format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"))
    )
}

/// Serves the bare repository of `remote` over HTTP; only `x-access-token:<TOKEN>` is let in.
/// Returns the clone URL.
async fn private_http(remote: &Remote) -> String {
    use axum::body::{Body, Bytes};
    use axum::http::{HeaderMap, Method, Response, Uri};
    use tokio::io::AsyncWriteExt;

    let root = PathBuf::from(remote.url.strip_prefix("file://").unwrap())
        .parent()
        .unwrap()
        .to_path_buf();
    let app = axum::Router::new().fallback(move |method: Method, uri: Uri, headers: HeaderMap, body: Bytes| {
        let root = root.clone();
        async move {
            let header = |n: &str| headers.get(n).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
            if header("authorization") != basic("x-access-token", TOKEN) {
                return Response::builder()
                    .status(401)
                    .header("www-authenticate", "Basic realm=\"git\"")
                    .body(Body::from("login required"))
                    .unwrap();
            }
            let mut child = tokio::process::Command::new("git")
                .arg("http-backend")
                .env("GIT_PROJECT_ROOT", &root)
                .env("GIT_HTTP_EXPORT_ALL", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("PATH_INFO", uri.path())
                .env("QUERY_STRING", uri.query().unwrap_or(""))
                .env("REQUEST_METHOD", method.as_str())
                .env("CONTENT_TYPE", header("content-type"))
                .env("CONTENT_LENGTH", body.len().to_string())
                .env("HTTP_CONTENT_ENCODING", header("content-encoding"))
                .env("GIT_PROTOCOL", header("git-protocol"))
                .env("REMOTE_USER", "x-access-token")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut stdin = child.stdin.take().unwrap();
            let writer = tokio::spawn(async move { stdin.write_all(&body).await });
            let out = child.wait_with_output().await.unwrap().stdout;
            let _ = writer.await;
            let split = out.windows(4).position(|w| w == b"\r\n\r\n").expect("CGI headers");
            let mut res = Response::builder().status(200);
            for line in String::from_utf8_lossy(&out[..split]).lines() {
                let (k, v) = line.split_once(": ").unwrap();
                if k.eq_ignore_ascii_case("status") {
                    res = res.status(v[..3].parse::<u16>().unwrap());
                } else {
                    res = res.header(k, v);
                }
            }
            res.body(Body::from(out[split + 4..].to_vec())).unwrap()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}/remote.git")
}

fn token_file(content: &str) -> (TempDir, String) {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("git_token");
    std::fs::write(&path, content).unwrap();
    let path = path.to_string_lossy().into_owned();
    (dir, path)
}

fn files_containing(dir: &Path, needle: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            let m = e.path().symlink_metadata().unwrap();
            if m.is_dir() {
                todo.push(e.path());
            } else if m.is_file()
                && std::fs::read(e.path())
                    .unwrap()
                    .windows(needle.len())
                    .any(|w| w == needle.as_bytes())
            {
                found.push(e.path());
            }
        }
    }
    found
}

#[tokio::test]
async fn private_repo_is_served_with_token_file_and_token_stays_out_of_log_data_and_pages() {
    let remote = Remote::new();
    let url = private_http(&remote).await;
    let (_t, file) = token_file(&format!("{TOKEN}\n"));
    let s = Server::start_url(&url, &[("GIT_TOKEN_FILE", &file), ("RUST_LOG", "trace")]).await;
    assert!(body(s.get("/", None).await).await.contains("main v1"));
    // the branch needs a second, lazy (blobless) fetch of its file contents: also authenticated
    let feat = s.select("feat%2Fmenu").await;
    assert!(body(s.get("/", Some(&feat)).await).await.contains("feat menu"));

    let mut pages = String::new();
    for p in ["/?git=nope", "/?git=-rf", "/missing.html"] {
        pages += &body(s.get(p, None).await).await;
    }
    let encoded = basic("x-access-token", TOKEN);
    for needle in [TOKEN, &encoded["Basic ".len()..]] {
        assert!(!pages.contains(needle), "token in a page");
        assert!(!s.log().contains(needle), "token in the log");
        let found = files_containing(s.data.path(), needle);
        assert!(found.is_empty(), "token on disk: {found:?}");
    }
}

#[tokio::test]
async fn private_repo_branch_link_follows_the_branch() {
    let remote = Remote::new();
    let url = private_http(&remote).await;
    let (_t, file) = token_file(&format!("{TOKEN}\n"));
    let s = Server::start_url(&url, &[("GIT_TOKEN_FILE", &file)]).await;
    let feat = s.select("feat%2Fmenu").await;
    remote.push("feat/menu", "<h1>feat menu v2</h1>");
    assert_eq!(body(s.get("/", Some(&feat)).await).await, "<h1>feat menu v2</h1>");
    assert!(!s.log().contains(TOKEN), "token in the log");
}

#[tokio::test]
async fn private_repo_without_or_with_wrong_token_gives_neutral_503() {
    let remote = Remote::new();
    let url = private_http(&remote).await;
    let (_t, wrong) = token_file("wrong-token-0badc0de");
    for extra in [vec![], vec![("GIT_TOKEN_FILE", wrong.as_str())]] {
        let s = Server::start_url(&url, &extra).await;
        for (p, cookie) in [
            ("/", None),
            ("/?git=feat%2Fmenu", None),
            // nothing was ever fetched: not "the branch is gone"
            ("/", Some("preview_ref=branch:feat/menu")),
        ] {
            let r = s.get(p, cookie).await;
            assert!(
                r.status() == StatusCode::SERVICE_UNAVAILABLE || r.status() == StatusCode::NOT_FOUND,
                "{p}: {}",
                r.status()
            );
            let b = body(r).await;
            assert!(
                !b.contains("wrong-token") && !b.contains("127.0.0.1") && !b.contains("fatal"),
                "{b}"
            );
            assert!(!b.contains("no longer available"), "{b}");
        }
        assert!(!s.log().contains("wrong-token"), "token in the log");
        assert!(s.stands().is_empty());
    }
}

/// Runs the binary to its end; returns (success, stdout + stderr).
fn run_once(args: &[&str], env: &[(&str, &str)]) -> (bool, String) {
    let data = TempDir::new().unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_git-preview"));
    cmd.args(args)
        .env("DATA_DIR", data.path())
        .env("LISTEN", format!("127.0.0.1:{}", free_port()))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in env {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return (true, "still running after 10 s".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let out = child.wait_with_output().unwrap();
    (
        out.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

#[test]
fn startup_rejects_unsafe_token_settings_without_printing_secrets() {
    let (_t, file) = token_file(TOKEN);
    let (_e, empty) = token_file("\n");
    let https = "https://example.com/site.git";
    for (env, want) in [
        (
            vec![("REPO_URL", "https://user:hunter2@example.com/site.git")],
            "must not contain credentials",
        ),
        (
            vec![
                ("REPO_URL", "http://example.com/site.git"),
                ("GIT_TOKEN_FILE", file.as_str()),
            ],
            "https",
        ),
        (
            vec![("REPO_URL", https), ("GIT_TOKEN_FILE", "/nonexistent/token")],
            "GIT_TOKEN_FILE",
        ),
        (
            vec![("REPO_URL", https), ("GIT_TOKEN_FILE", empty.as_str())],
            "GIT_TOKEN_FILE",
        ),
    ] {
        let (ok, out) = run_once(&[], &env);
        assert!(!ok && out.contains(want), "{env:?}: {out}");
        assert!(!out.contains("hunter2") && !out.contains(TOKEN), "{out}");
    }
}

#[test]
fn askpass_gives_the_token_only_to_the_origin_of_repo_url() {
    let (_t, file) = token_file(&format!("{TOKEN}\n"));
    let env = [
        ("GIT_PREVIEW_ASKPASS_ORIGIN", "https://example.com"),
        ("GIT_TOKEN_FILE", file.as_str()),
    ];
    let (ok, out) = run_once(&["Username for 'https://example.com': "], &env);
    assert!(ok && out == "x-access-token\n", "{out:?}");
    let (ok, out) = run_once(&["Password for 'https://x-access-token@example.com': "], &env);
    assert!(ok && out == format!("{TOKEN}\n"), "{out:?}");
    for prompt in [
        "Password for 'https://x-access-token@evil.example.com': ",
        "Password for 'https://example.com.evil.example.com': ",
        "Password for 'http://x-access-token@example.com': ",
        "Password for 'https://example.com@evil.example.com': ",
        "Enter passphrase: ",
    ] {
        let (ok, out) = run_once(&[prompt], &env);
        assert!(!ok && !out.contains(TOKEN), "{prompt}: {out}");
    }
}

// ---------------------------------------------------------------------------------------------
// PHP: a real php-fpm process, spoken to over FastCGI.

struct PhpFpm {
    child: Child,
    addr: String,
    _tmp: TempDir,
}

impl Drop for PhpFpm {
    fn drop(&mut self) {
        // TERM (not KILL) so the master takes its workers with it; only our own PID
        let _ = Command::new("kill").arg(self.child.id().to_string()).status();
        let _ = self.child.wait();
    }
}

fn php_fpm_binary() -> PathBuf {
    if let Some(p) = std::env::var_os("PHP_FPM_BIN") {
        return p.into();
    }
    let path = std::env::var("PATH").unwrap_or_default();
    path.split(':')
        .chain(["/usr/sbin", "/opt/homebrew/sbin", "/usr/local/sbin"])
        .flat_map(|d| {
            ["php-fpm", "php-fpm8.4", "php-fpm8.3", "php-fpm8.2"]
                .iter()
                .map(move |n| Path::new(d).join(n))
        })
        .find(|p| p.is_file())
        .expect("these tests need php-fpm (or PHP_FPM_BIN)")
}

impl PhpFpm {
    fn start() -> PhpFpm {
        PhpFpm::start_on("127.0.0.1".parse().unwrap())
    }

    fn start_on(ip: std::net::IpAddr) -> PhpFpm {
        let tmp = TempDir::new().unwrap();
        let port = std::net::TcpListener::bind((ip, 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let addr = format!("{ip}:{port}");
        let conf = tmp.path().join("fpm.conf");
        std::fs::write(
            &conf,
            format!(
                "[global]\nerror_log = {}\ndaemonize = no\n[www]\nlisten = {addr}\npm = static\npm.max_children = 2\n",
                tmp.path().join("fpm.log").display()
            ),
        )
        .unwrap();
        let child = Command::new(php_fpm_binary())
            .arg("--nodaemonize")
            .arg("--fpm-config")
            .arg(&conf)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start php-fpm");
        let deadline = Instant::now() + Duration::from_secs(20);
        while std::net::TcpStream::connect(&addr).is_err() {
            assert!(Instant::now() < deadline, "php-fpm did not come up");
            std::thread::sleep(Duration::from_millis(100));
        }
        PhpFpm { child, addr, _tmp: tmp }
    }
}

const ECHO_PHP: &[u8] = br#"<?php
header('X-App: yes');
header('Set-Cookie: a=1');
header('Set-Cookie: b=2', false);
http_response_code(201);
echo 'marker-source ', $_SERVER['REQUEST_METHOD'], ' q=', $_GET['q'] ?? '', ' p=', $_POST['name'] ?? '',
    ' auth=', $_SERVER['HTTP_AUTHORIZATION'] ?? 'none', ' proxy=', $_SERVER['HTTP_PROXY'] ?? 'none',
    ' token=', getenv('GIT_TOKEN_FILE') ?: 'none';
"#;

/// `Remote::new()` plus PHP files on main and feat/menu and symlinks that try to get out.
fn php_remote(outside: &str) -> Remote {
    let remote = Remote::new();
    let work = &remote.work;
    git(work, &["checkout", "-q", "main"]);
    write(work, "index.php", b"<?php echo 'php main ', 6 * 7;");
    write(work, "echo.php", ECHO_PHP);
    write(work, "cookies.php", b"<?php echo $_SERVER['HTTP_COOKIE'] ?? 'none';");
    write(
        work,
        "headers.php",
        br#"<?php
foreach ($_SERVER as $k => $v) { if (str_starts_with($k, 'HTTP_')) { echo $k, '=', $v, "\n"; } }
"#,
    );
    // branch code calling back into git-preview
    write(
        work,
        "call.php",
        br#"<?php
$f = fopen($_GET['u'], 'r', false, stream_context_create(['http' => ['ignore_errors' => true, 'follow_location' => 0]]));
echo stream_get_meta_data($f)['wrapper_data'][0], "\\n", stream_get_contents($f);
"#,
    );
    write(work, "go.php", b"<?php header('Location: /echo.php');");
    write(work, "lib.phtml", b"<?php /* marker-source */");
    write(work, "upper.PHP", b"<?php /* marker-source */");
    write(work, "only/index.html", b"<p>static index</p>");
    std::os::unix::fs::symlink("echo.php", work.join("source.txt")).unwrap();
    std::os::unix::fs::symlink(outside, work.join("leak.txt")).unwrap();
    std::os::unix::fs::symlink(outside, work.join("leak.php")).unwrap();
    git(work, &["add", "."]);
    git(work, &["commit", "-q", "-m", "php main"]);
    git(work, &["checkout", "-q", "feat/menu"]);
    write(work, "index.php", b"<?php echo 'php feat ', 6 * 7;");
    git(work, &["add", "."]);
    git(work, &["commit", "-q", "-m", "php feat"]);
    git(work, &["push", "-q", "origin", "main", "feat/menu"]);
    remote
}

#[tokio::test]
async fn private_php_repo_runs_php_of_main_and_of_a_branch() {
    let (_t, file) = token_file(TOKEN);
    let remote = php_remote(&file);
    let url = private_http(&remote).await;
    let fpm = PhpFpm::start();
    let s = Server::start_url(&url, &[("GIT_TOKEN_FILE", &file), ("PHP_FPM", &fpm.addr)]).await;

    let r = s.get("/", None).await;
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(r.headers()["x-robots-tag"], "noindex, nofollow");
    assert_eq!(body(r).await, "php main 42");
    let feat = s.select("feat%2Fmenu").await;
    assert_eq!(body(s.get("/", Some(&feat)).await).await, "php feat 42");
    // static files and a directory with index.html only keep working
    assert_eq!(body(s.get("/style.css", None).await).await, "body{}");
    assert_eq!(body(s.get("/only/", None).await).await, "<p>static index</p>");
}

#[tokio::test]
async fn php_gets_method_query_body_and_returns_status_and_headers() {
    let (_t, file) = token_file(TOKEN);
    let remote = php_remote(&file);
    let fpm = PhpFpm::start();
    let s = Server::start(&remote, &[("PHP_FPM", &fpm.addr)]).await;

    let r = s
        .client
        .post(format!("{}/echo.php?q=x%20y", s.base))
        .header("content-type", "application/x-www-form-urlencoded")
        .header("authorization", basic("viewer", "login-password"))
        .header("proxy", "http://evil.example.com")
        .body("name=Ada")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::CREATED);
    assert_eq!(r.headers()["x-app"], "yes");
    assert_eq!(r.headers().get_all(SET_COOKIE).iter().count(), 2);
    // the login of the reverse proxy and the `Proxy` header never reach the previewed code
    assert_eq!(
        body(r).await,
        "marker-source POST q=x y p=Ada auth=none proxy=none token=none"
    );
    let r = s
        .client
        .get(format!("{}/echo.php", s.base))
        .header("authorization", "Bearer app-token")
        .send()
        .await
        .unwrap();
    assert!(body(r).await.contains("auth=Bearer app-token"));

    let r = s.get("/go.php", None).await;
    assert_eq!(r.status(), StatusCode::FOUND);
    assert_eq!(r.headers()[LOCATION], "/echo.php");

    // POST stays unsupported for static files
    let r = s.client.post(format!("{}/style.css", s.base)).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn php_source_and_files_outside_the_stand_are_never_served() {
    let (_t, file) = token_file(TOKEN);
    let remote = php_remote(&file);
    let fpm = PhpFpm::start();
    for extra in [vec![], vec![("PHP_FPM", fpm.addr.as_str())]] {
        let s = Server::start(&remote, &extra).await;
        let mut paths = vec!["/lib.phtml", "/upper.PHP", "/leak.txt", "/leak.php"];
        if extra.is_empty() {
            // without PHP_FPM nothing runs, and no source may be shown either
            paths.extend(["/echo.php", "/source.txt", "/go.php"]);
        }
        for p in paths {
            let r = s.get(p, None).await;
            assert_eq!(r.status(), StatusCode::NOT_FOUND, "{p} {extra:?}");
            let b = body(r).await;
            assert!(!b.contains("marker-source") && !b.contains(TOKEN), "{p}: {b}");
        }
        if extra.is_empty() {
            let b = body(s.get("/echo.php", None).await).await;
            assert!(b.contains("PHP is not enabled"), "{b}");
        } else {
            // a symlink to a script runs it, it does not show it
            let b = body(s.get("/source.txt", None).await).await;
            assert!(b.starts_with("marker-source GET"), "{b}");
        }
    }
}

#[tokio::test]
async fn php_container_down_gives_neutral_503() {
    let (_t, file) = token_file(TOKEN);
    let remote = php_remote(&file);
    let addr = format!("127.0.0.1:{}", free_port());
    let s = Server::start(&remote, &[("PHP_FPM", &addr)]).await;
    let r = s.get("/", None).await;
    assert_eq!(r.status(), StatusCode::SERVICE_UNAVAILABLE);
    let b = body(r).await;
    assert!(b.contains("not available right now") && !b.contains(&addr), "{b}");
    assert!(body(s.get("/style.css", None).await).await.contains("body{}"));
}

/// An address of this machine that is not loopback: stands in for the address of the `web` container.
fn lan_ip() -> std::net::IpAddr {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
    // no packet is sent; this only asks which local address would be used
    s.connect("192.0.2.1:9").expect("these tests need a network interface");
    s.local_addr().unwrap().ip()
}

#[tokio::test]
async fn branch_code_in_the_php_container_cannot_call_back_in() {
    let (_t, file) = token_file(TOKEN);
    let remote = php_remote(&file);
    let ip = lan_ip();
    let fpm = PhpFpm::start_on(ip);
    let s = Server::start(&remote, &[("PHP_FPM", &fpm.addr), ("LISTEN_IP", "0.0.0.0")]).await;
    let port = s.base.rsplit(':').next().unwrap();

    // from the address of the PHP container nothing is answered: no state, no cookie, no file
    for target in ["/?git=feat%2Fmenu", "/", "/style.css"] {
        let url = format!("http://{ip}:{port}{target}");
        let url: String = form_urlencoded::byte_serialize(url.as_bytes()).collect();
        let called = body(s.get(&format!("/call.php?u={url}"), None).await).await;
        assert!(called.starts_with("HTTP/1.1 403"), "{target}: {called}");
        assert!(
            !called.contains("body{}") && !called.contains("php main"),
            "{target}: {called}"
        );
    }
    // everyone else (the reverse proxy) is served as before
    assert_eq!(body(s.get("/", None).await).await, "php main 42");
}

#[tokio::test]
async fn cookies_of_the_login_and_of_git_preview_do_not_reach_php() {
    let (_t, file) = token_file(TOKEN);
    let remote = php_remote(&file);
    let fpm = PhpFpm::start();
    let s = Server::start(
        &remote,
        &[("PHP_FPM", &fpm.addr), ("PHP_HIDE_COOKIES", "my_login, other")],
    )
    .await;
    let main = s.select("main").await;
    let cookies = format!(
        "_oauth2_proxy=a; _oauth2_proxy_1=b; authelia_session=c; authentik_proxy_x=d; CF_Authorization=e; \
         _forward_auth=f; my_login=g; PHPSESSID=keep; {main}; app=1"
    );
    assert_eq!(
        body(s.get("/cookies.php", Some(&cookies)).await).await,
        "PHPSESSID=keep; app=1"
    );
    assert_eq!(body(s.get("/cookies.php", Some("my_login=g")).await).await, "none");
}

#[tokio::test]
async fn login_headers_of_the_proxy_do_not_reach_php() {
    let (_t, file) = token_file(TOKEN);
    let remote = php_remote(&file);
    let fpm = PhpFpm::start();
    let s = Server::start(
        &remote,
        &[("PHP_FPM", &fpm.addr), ("PHP_HIDE_HEADERS", "X-My-Login, x-other-")],
    )
    .await;
    let mut req = s.client.get(format!("{}/headers.php", s.base));
    for name in [
        "Cf-Access-Jwt-Assertion",
        "Cf-Access-Token",
        "Cf-Access-Client-Secret",
        "X-Auth-Request-Access-Token",
        "X-Auth-Request-User",
        "X-Forwarded-Access-Token",
        "X-Forwarded-Id-Token",
        "X-Authentik-Jwt",
        "X-Amzn-Oidc-Data",
        "X-Goog-Iap-Jwt-Assertion",
        "X-Pomerium-Jwt-Assertion",
        "Proxy-Authorization",
        "X-My-Login",
        "X-Other-Secret",
    ] {
        req = req.header(name, "login-secret");
    }
    let seen = body(req.header("x-app-token", "keep").send().await.unwrap()).await;
    assert!(!seen.contains("login-secret"), "{seen}");
    assert!(seen.contains("HTTP_X_APP_TOKEN=keep"), "{seen}");
}

#[tokio::test]
async fn directory_without_trailing_slash_redirects_to_it() {
    let remote = Remote::new();
    let work = &remote.work;
    git(work, &["checkout", "-q", "main"]);
    write(work, "docs/index.html", b"<p>docs</p>");
    write(work, "docs/deep er/index.html", b"<p>deeper</p>");
    write(work, "empty/file.txt", b"x");
    std::os::unix::fs::symlink("docs", work.join("docs-link")).unwrap();
    git(work, &["add", "."]);
    git(work, &["commit", "-q", "-m", "docs"]);
    git(work, &["push", "-q", "origin", "main"]);
    let s = Server::start(&remote, &[]).await;
    for (from, to) in [
        ("/docs", "/docs/"),
        ("/docs?a=1&b=%2F", "/docs/?a=1&b=%2F"),
        ("/docs/deep%20er", "/docs/deep%20er/"),
        ("/docs-link", "/docs-link/"),
        // never to another host
        ("//docs", "/docs/"),
    ] {
        let r = s.get(from, None).await;
        assert_eq!(r.status(), StatusCode::MOVED_PERMANENTLY, "{from}");
        assert_eq!(r.headers()[LOCATION], to, "{from}");
        assert_eq!(r.headers()["cache-control"], "no-store", "{from}");
    }
    assert_eq!(body(s.get("/docs/", None).await).await, "<p>docs</p>");
    // a file is served as it is, without a redirect
    for (path, content) in [("/docs/index.html", "<p>docs</p>"), ("/empty/file.txt", "x")] {
        let r = s.get(path, None).await;
        assert_eq!(r.status(), StatusCode::OK, "{path}");
        assert_eq!(body(r).await, content, "{path}");
    }
    // a folder without an index stays a missing page
    assert_eq!(s.get("/empty", None).await.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn large_files_are_streamed_not_read_into_memory() {
    const SIZE: usize = 32 * 1024 * 1024;
    let remote = Remote::new();
    let work = &remote.work;
    git(work, &["checkout", "-q", "main"]);
    write(work, "video.mp4", &vec![7u8; SIZE]);
    git(work, &["add", "."]);
    git(work, &["commit", "-q", "-m", "video"]);
    git(work, &["push", "-q", "origin", "main"]);
    let s = Server::start(&remote, &[]).await;

    // eight downloads that are not read: whatever the server holds for them stays in its memory
    let mut open = Vec::new();
    for _ in 0..8 {
        let r = s.get("/video.mp4", None).await;
        assert_eq!(r.headers()["content-length"], SIZE.to_string().as_str());
        open.push(r);
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    let ps = Command::new("ps")
        .args(["-o", "rss=", "-p", &s.child.id().to_string()])
        .output()
        .expect("ps");
    let rss_mb = String::from_utf8_lossy(&ps.stdout)
        .trim()
        .parse::<usize>()
        .expect("rss")
        / 1024;
    assert!(rss_mb < 100, "server holds {rss_mb} MB");
    for r in open {
        assert_eq!(r.bytes().await.unwrap().len(), SIZE);
    }
}

#[test]
fn compose_example_restarts_both_services() {
    let compose = include_str!("../compose.example.yaml");
    let services = compose.split("\nsecrets:").next().unwrap();
    for name in ["git-preview", "web"] {
        let block = services.split(&format!("\n  {name}:\n")).nth(1).expect(name);
        let block: Vec<&str> = block
            .lines()
            .take_while(|l| l.is_empty() || l.starts_with("    "))
            .collect();
        assert!(block.contains(&"    restart: unless-stopped"), "{name}");
    }
}

#[tokio::test]
async fn git_does_not_follow_a_redirect_when_it_has_a_token() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    async fn serve(app: axum::Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}")
    }
    let hits = Arc::new(AtomicUsize::new(0));
    let seen = hits.clone();
    let elsewhere = serve(axum::Router::new().fallback(move || {
        seen.fetch_add(1, Ordering::SeqCst);
        async { axum::http::StatusCode::NOT_FOUND }
    }))
    .await;
    let origin = serve(axum::Router::new().fallback(move |uri: axum::http::Uri| {
        let to = format!("{elsewhere}{uri}");
        async move { axum::response::Redirect::temporary(&to) }
    }))
    .await;
    let (_t, file) = token_file(TOKEN);
    let s = Server::start_url(&format!("{origin}/remote.git"), &[("GIT_TOKEN_FILE", &file)]).await;
    assert_eq!(s.get("/", None).await.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(hits.load(Ordering::SeqCst), 0, "Git followed the redirect");
}

#[tokio::test]
async fn token_file_needs_only_0600_and_an_unreadable_one_says_what_to_do() {
    let remote = Remote::new();
    let url = private_http(&remote).await;
    let (_t, file) = token_file(TOKEN);
    let mode = |m: u32| std::fs::set_permissions(&file, std::fs::Permissions::from_mode(m)).unwrap();
    mode(0o600);
    let s = Server::start_url(&url, &[("GIT_TOKEN_FILE", &file)]).await;
    assert!(body(s.get("/", None).await).await.contains("main v1"));
    mode(0o000);
    // root reads it anyway; the real `chown` case runs in scripts/smoke.sh
    if std::fs::read(&file).is_err() {
        let (ok, out) = run_once(&[], &[("REPO_URL", &url), ("GIT_TOKEN_FILE", &file)]);
        assert!(!ok && out.contains("chown") && !out.contains(TOKEN), "{out}");
    }
}

#[test]
fn image_script_speaks_english_and_has_no_old_aliases() {
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/image-local.sh");
    for args in [&[][..], &["bauen"], &["aufraeumen"]] {
        let out = Command::new("bash").arg(script).args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stderr),
            "Usage: scripts/image-local.sh build|clean\n"
        );
    }
}

/// Commits `text` as `index.html` on the checked out branch and pushes it to `refspec`.
fn push(remote: &Remote, text: &str, refspec: &str) -> String {
    write(&remote.work, "index.html", text.as_bytes());
    git(&remote.work, &["commit", "-q", "-am", text]);
    git(&remote.work, &["push", "-q", "origin", refspec]);
    git(&remote.work, &["rev-parse", "HEAD"])
}

#[tokio::test]
async fn explicit_selection_right_after_a_push_shows_the_new_state() {
    let remote = Remote::new();
    let s = Server::start(&remote, &[("FETCH_INTERVAL_SECS", "30")]).await;
    assert!(body(s.get("/", None).await).await.contains("main v1"));
    let started = Instant::now();

    // a new branch
    git(&remote.work, &["checkout", "-q", "-b", "fresh", "main"]);
    let sha = push(&remote, "fresh v1", "fresh");
    assert_eq!(s.select("fresh").await, "preview_ref=branch:fresh");
    assert!(s.stands().contains(&sha));

    // another push to the same branch, selected at once
    let sha = push(&remote, "fresh v2", "fresh");
    assert_eq!(s.select("fresh").await, "preview_ref=branch:fresh");
    assert!(s.stands().contains(&sha));

    // a pull request
    let sha = push(&remote, "pr 12 v2", "+HEAD:refs/pull/12/head");
    assert_eq!(s.select("pr-12").await, format!("preview_ref={sha}"));

    // a commit not fetched yet
    let sha = push(&remote, "fresh v3", "fresh");
    assert_eq!(s.select(&sha).await, format!("preview_ref={sha}"));

    // the remote is not asked more than once every two seconds
    assert!(started.elapsed() >= Duration::from_secs(6), "{:?}", started.elapsed());

    // visits without `?git=` stay throttled
    git(&remote.work, &["checkout", "-q", "main"]);
    push(&remote, "main v2", "main");
    assert!(body(s.get("/", None).await).await.contains("main v1"));
}

#[tokio::test]
async fn frequent_selections_do_not_keep_the_default_state_old() {
    let remote = Remote::new();
    let s = Server::start(&remote, &[("FETCH_INTERVAL_SECS", "3")]).await;
    git(&remote.work, &["checkout", "-q", "main"]);
    push(&remote, "main v2", "main");
    let deadline = Instant::now() + Duration::from_secs(12);
    while !body(s.get("/", None).await).await.contains("main v2") {
        assert!(Instant::now() < deadline, "default state stays old");
        s.select("feat%2Fmenu").await;
    }
}

#[tokio::test]
async fn a_selected_state_that_is_gone_is_reported_not_replaced_by_the_default() {
    let remote = Remote::new();
    let s = Server::start(&remote, &[("MAX_REFS", "1")]).await;
    let cookie = s.select(&remote.feat).await;

    // removed from disk but still on its branch: built again, no notice
    s.select("pr-12").await;
    assert!(!s.stands().contains(&remote.feat));
    assert!(body(s.get("/", Some(&cookie)).await).await.contains("feat menu"));

    // branch deleted and the stand cleaned up
    git(&remote.work, &["push", "-q", "origin", "--delete", "feat/menu"]);
    s.select("pr-12").await;
    assert!(!s.stands().contains(&remote.feat));
    for path in ["/", "/sub/page.html"] {
        let r = s.get(path, Some(&cookie)).await;
        assert_eq!(r.status(), StatusCode::NOT_FOUND, "{path}");
        assert_clears_cookie(&r);
        let b = body(r).await;
        assert!(b.contains("The state you selected is no longer available"), "{b}");
        assert!(b.contains("href=\"/?git=-\""), "{b}");
        assert!(!b.contains("main v1"), "{b}");
    }
    // a style sheet or script of the old page must not use up the notice: the cookie stays until
    // a page is asked for
    for (dest, clears) in [("style", false), ("empty", false), ("document", true), ("iframe", true)] {
        let r = s
            .client
            .get(format!("{}/style.css", s.base))
            .header(COOKIE, &cookie)
            .header("sec-fetch-dest", dest)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::NOT_FOUND, "{dest}");
        assert_eq!(r.headers().get(SET_COOKIE).is_some(), clears, "{dest}");
    }
    // the way back: clearing the cookie serves the default state again
    let r = s.get("/?git=-", Some(&cookie)).await;
    assert!(r.headers()[SET_COOKIE].to_str().unwrap().contains("Max-Age=0"));
    assert!(body(s.get("/", None).await).await.contains("main v1"));
}

/// The browser drops the selection, so its next request gets the default state.
fn assert_clears_cookie(r: &reqwest::Response) {
    let c = r.headers()[SET_COOKIE].to_str().unwrap();
    assert!(c.starts_with("preview_ref=;") && c.contains("Max-Age=0"), "{c}");
}

#[tokio::test]
async fn selection_with_an_unreachable_remote_says_so_instead_of_showing_the_old_state() {
    let remote = Remote::new();
    let s = Server::start(&remote, &[("FETCH_INTERVAL_SECS", "30")]).await;
    let cookie = s.select("feat%2Fmenu").await;
    remote.push("feat/menu", "<h1>feat v2</h1>");
    let bare = PathBuf::from(remote.url.trim_start_matches("file://"));
    std::fs::rename(&bare, bare.with_extension("gone")).unwrap();

    for value in ["feat%2Fmenu", "pr-12", "0123456789"] {
        let r = s.get(&format!("/?git={value}"), None).await;
        assert_eq!(r.status(), StatusCode::SERVICE_UNAVAILABLE, "{value}");
        assert!(r.headers().get(SET_COOKIE).is_none(), "{value}");
        let b = body(r).await;
        assert!(b.contains("The repository cannot be reached"), "{b}");
    }
    // what is there stays usable: cookies, the default state and a commit link
    assert!(body(s.get("/", Some(&cookie)).await).await.contains("feat menu"));
    assert!(body(s.get("/", None).await).await.contains("main v1"));
    s.select(&remote.feat).await;
}
