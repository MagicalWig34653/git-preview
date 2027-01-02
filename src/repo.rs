//! Git access: one bare, blobless repository, fetch, resolve, one directory of hard links per stand
//! (see [`crate::stand`]).
//! Git runs as a program with an argument list, never through a shell. Directory names are always
//! full commit ids that came out of Git, never user input.
use crate::config::Config;
use crate::refs::{RefInput, Selection, is_full_sha};
use crate::state::{StandInfo, State, eviction_order, expired};
use crate::{stand, token};
use std::collections::btree_map::Entry;
use std::collections::{HashMap, HashSet};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex as SyncMutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::sync::Mutex;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// ref does not exist in the remote, or commit not reachable from a branch or PR
    NotFound,
    /// the selection cannot be served any more: the followed branch (or `DEFAULT_REF`) does not
    /// exist in the remote, or the commit has no stand and is not reachable to build one
    Gone,
    /// a selection needs fresh refs and the remote cannot be asked
    Unreachable,
    /// `MAX_DISK_MB` reached
    Full,
    /// Git or disk failed (details only in the log)
    Unavailable,
}

/// All branches and pull requests, without file contents.
const FETCH: &[&str] = &[
    "fetch",
    "--quiet",
    "--prune",
    "--no-tags",
    "--filter=blob:none",
    "origin",
];

/// Smallest gap between two fetches that `?git=` asks for, so that it cannot hammer the remote.
const SELECT_FETCH_GAP: Duration = Duration::from_secs(2);

pub struct Repo {
    cfg: Config,
    git_dir: PathBuf,
    stands_dir: PathBuf,
    state_file: PathBuf,
    /// serialises all writing Git work (fetch, building and removing stands)
    git_lock: Mutex<()>,
    /// written only while `git_lock` is held, but readable without it
    fetched: SyncMutex<Fetch>,
    state: SyncMutex<State>,
    /// commits that did not fit under `MAX_DISK_MB`, with the default stand of that time: building
    /// them again would only download their files again
    rejected: SyncMutex<HashSet<(String, Option<String>)>>,
    /// the default stand with which even a fresh repository copy was over `MAX_DISK_MB`
    hopeless: SyncMutex<Option<Option<String>>>,
    auth: Option<Auth>,
}

/// How Git gets the token: this program as `GIT_ASKPASS`, see [`crate::token`].
struct Auth {
    askpass: PathBuf,
    token_file: PathBuf,
    origin: String,
}

#[derive(Default)]
struct Fetch {
    last: Option<Instant>,
    /// the last fetch did not get through to the remote
    failed: bool,
    /// followed branches (`DEFAULT_REF` and those of cookies) with the stand served for them
    heads: HashMap<String, Head>,
}

/// The newest built stand of a followed branch.
struct Head {
    sha: String,
    /// the last fetch moved the branch
    stale: bool,
    /// a request is building the new stand; until it is there the others get `sha`
    building: bool,
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl Repo {
    /// Creates the data layout and the bare, blobless repository (no network access).
    pub async fn open(cfg: Config) -> Result<Repo, String> {
        let auth = match &cfg.git_token_file {
            Some(file) => {
                token::read(file)?;
                Some(Auth {
                    askpass: std::env::current_exe().map_err(|e| format!("cannot find myself: {e}"))?,
                    token_file: std::path::absolute(file).map_err(|e| format!("GIT_TOKEN_FILE: {e}"))?,
                    origin: token::origin(&cfg.repo_url).ok_or("GIT_TOKEN_FILE needs an https REPO_URL")?,
                })
            }
            None => None,
        };
        let git_dir = cfg.data_dir.join("repo.git");
        let stands_dir = cfg.data_dir.join("stands");
        let state_file = cfg.data_dir.join("state.json");
        tokio::fs::create_dir_all(&stands_dir)
            .await
            .map_err(|e| format!("cannot create {}: {e}", stands_dir.display()))?;
        stand::prepare(&stands_dir).map_err(|e| format!("cannot prepare {}: {e}", stands_dir.display()))?;
        let state = std::fs::read(&state_file)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let repo = Repo {
            git_dir,
            stands_dir,
            state_file,
            git_lock: Mutex::new(()),
            fetched: SyncMutex::new(Fetch::default()),
            state: SyncMutex::new(state),
            rejected: SyncMutex::default(),
            hopeless: SyncMutex::default(),
            auth,
            cfg,
        };
        // stands left without an entry (state.json lost, or the process stopped before saving)
        for e in std::fs::read_dir(&repo.stands_dir).into_iter().flatten().flatten() {
            let name = e.file_name();
            if let Some(sha) = name.to_str().filter(|n| is_full_sha(n))
                && e.file_type().is_ok_and(|t| t.is_dir())
            {
                repo.adopt(sha);
            }
        }
        if !repo.git_dir.join("HEAD").exists() {
            repo.init_bare(&repo.git_dir)
                .await
                .map_err(|_| "cannot initialise the repository".to_string())?;
        }
        Ok(repo)
    }

    async fn init_bare(&self, path: &Path) -> Result<(), Error> {
        let dir = path.to_string_lossy().into_owned();
        git(None, None, &["init", "--quiet", "--bare", &dir]).await?;
        let url = self.cfg.repo_url.as_str();
        for args in [
            &["config", "core.repositoryformatversion", "1"][..],
            &["config", "extensions.partialClone", "origin"],
            &["config", "gc.auto", "0"],
            &["config", "remote.origin.url", url],
            &["config", "remote.origin.promisor", "true"],
            &["config", "remote.origin.partialclonefilter", "blob:none"],
            &["config", "--add", "remote.origin.fetch", "+refs/heads/*:refs/heads/*"],
            &[
                "config",
                "--add",
                "remote.origin.fetch",
                "+refs/pull/*/head:refs/pull/*/head",
            ],
        ] {
            git(Some(path), self.auth.as_ref(), args).await?;
        }
        Ok(())
    }

    pub fn stand_dir(&self, sha: &str) -> PathBuf {
        debug_assert!(is_full_sha(sha));
        self.stands_dir.join(sha)
    }

    /// `?git=`: resolve against the current remote refs and make sure the stand exists. A branch
    /// stays a branch, so that the cookie follows it; everything else is fixed to the commit. Only a
    /// commit that is already known needs no fetch. A commit whose stand is still there stays
    /// selectable after its branch or pull request was rewritten or deleted.
    pub async fn select(&self, input: &RefInput) -> Result<Selection, Error> {
        let asked = Instant::now();
        let _git = self.git_lock.lock().await;
        if let RefInput::Branch(name) = input {
            self.fetch_since(asked).await?;
            self.follow(name).await.map_err(|e| match e {
                Error::Gone => Error::NotFound,
                e => e,
            })?;
            return Ok(Selection::Branch(name.clone()));
        }
        let known = match input {
            RefInput::Commit(c) => self.resolve(input).await.ok().or_else(|| self.kept_stand(c)),
            _ => None,
        };
        let sha = match known {
            Some(sha) => sha,
            None => {
                self.fetch_since(asked).await?;
                self.resolve(input).await?
            }
        };
        self.ensure_and_cleanup(&sha, self.default_sha().as_deref()).await?;
        Ok(Selection::Commit(sha))
    }

    /// Stand to serve for a request: the one the cookie selects, without a usable cookie
    /// `DEFAULT_REF`. Returns the commit id. A selection that cannot be served any more
    /// ([`Error::Gone`]) is never silently replaced.
    pub async fn stand_for(&self, cookie: Option<&Selection>) -> Result<String, Error> {
        match cookie {
            Some(Selection::Branch(name)) => self.branch_stand(name).await,
            Some(Selection::Commit(sha)) => {
                if self.stand_dir(sha).is_dir() {
                    self.touch(sha);
                    return Ok(sha.clone());
                }
                // stand was cleaned up: bring it back if the commit is still reachable
                let _git = self.git_lock.lock().await;
                if self.resolve(&RefInput::Commit(sha.clone())).await.is_ok() {
                    self.ensure_and_cleanup(sha, self.default_sha().as_deref()).await?;
                    return Ok(sha.clone());
                }
                Err(Error::Gone)
            }
            None => self.default_stand().await,
        }
    }

    /// Fetches and creates the default stand; also used at startup. Does not wait for other Git
    /// work if the stand is there and recent enough.
    pub async fn default_stand(&self) -> Result<String, Error> {
        self.branch_stand(&self.cfg.default_ref).await.map_err(|e| match e {
            Error::Gone => Error::Unavailable,
            e => e,
        })
    }

    /// The newest stand of a branch. Does not wait for other Git work if the stand is there and
    /// no fetch is due.
    async fn branch_stand(&self, name: &str) -> Result<String, Error> {
        if let Some(sha) = self.current(name) {
            return Ok(sha);
        }
        let _git = self.git_lock.lock().await;
        // whoever held the lock may have built it meanwhile
        if let Some(sha) = self.current(name) {
            return Ok(sha);
        }
        self.fetch().await;
        match self.follow(name).await {
            // without the default branch nothing was ever fetched: that says nothing about `name`
            Err(Error::Gone)
                if self
                    .resolve(&RefInput::Branch(self.cfg.default_ref.clone()))
                    .await
                    .is_err() =>
            {
                Err(Error::Unavailable)
            }
            result => result,
        }
    }

    /// The published stand of a branch, if it is there and no fetch is due.
    fn current(&self, name: &str) -> Option<String> {
        let sha = {
            let f = self.fetched.lock().unwrap();
            // every fetch checks the followed branches, so the time of the last one counts for all
            if self.due(f.last) {
                return None;
            }
            let head = f.heads.get(name)?;
            if head.stale && !head.building {
                return None;
            }
            head.sha.clone()
        };
        if !self.stand_dir(&sha).is_dir() {
            return None;
        }
        self.touch(&sha);
        Some(sha)
    }

    /// Resolves the branch, builds its stand and publishes it. Only call while holding `git_lock`.
    async fn follow(&self, name: &str) -> Result<String, Error> {
        let sha = self
            .resolve(&RefInput::Branch(name.to_string()))
            .await
            .map_err(|_| Error::Gone)?;
        if let Some(head) = self.fetched.lock().unwrap().heads.get_mut(name) {
            head.building = true;
        }
        let default = if name == self.cfg.default_ref {
            Some(sha.clone())
        } else {
            self.default_sha()
        };
        // published only once the stand exists: until then visitors keep getting the old one
        let built = self.ensure_and_cleanup(&sha, default.as_deref()).await;
        let mut f = self.fetched.lock().unwrap();
        if let Err(e) = built {
            if let Some(head) = f.heads.get_mut(name) {
                head.building = false;
            }
            return Err(e);
        }
        let head = Head {
            sha: sha.clone(),
            stale: false,
            building: false,
        };
        f.heads.insert(name.to_string(), head);
        Ok(sha)
    }

    /// The one built stand whose commit id starts with `prefix`. It was reachable when it was built.
    fn kept_stand(&self, prefix: &str) -> Option<String> {
        let mut found = std::fs::read_dir(&self.stands_dir)
            .ok()?
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|name| is_full_sha(name) && name.starts_with(prefix));
        let sha = found.next()?;
        found.next().is_none().then_some(sha)
    }

    fn default_sha(&self) -> Option<String> {
        let f = self.fetched.lock().unwrap();
        f.heads.get(&self.cfg.default_ref).map(|h| h.sha.clone())
    }

    /// After a fetch: forgets deleted branches and marks moved ones, so that their next request
    /// builds the new stand, whoever caused the fetch.
    async fn check_heads(&self) {
        let refs = self
            .git(&["for-each-ref", "--format=%(objectname) %(refname)", "refs/heads"])
            .await
            .unwrap_or_default();
        let now_at: HashMap<&str, &str> = refs
            .lines()
            .filter_map(|l| l.split_once(' '))
            .filter_map(|(sha, name)| Some((name.strip_prefix("refs/heads/")?, sha)))
            .collect();
        self.fetched.lock().unwrap().heads.retain(|name, head| {
            // nobody else builds while this holds `git_lock`; a cancelled request may have left it
            head.building = false;
            let sha = now_at.get(name.as_str());
            head.stale = sha.is_some_and(|s| *s != head.sha);
            sha.is_some()
        });
    }

    /// Periodic cleanup (days, count, disk) without creating anything.
    pub async fn cleanup(&self) {
        let _git = self.git_lock.lock().await;
        self.cleanup_locked(self.default_sha().as_deref(), None).await;
    }

    /// Whether `FETCH_INTERVAL_SECS` have passed since `at`.
    fn due(&self, at: Option<Instant>) -> bool {
        at.is_none_or(|t| t.elapsed() >= Duration::from_secs(self.cfg.fetch_interval_secs))
    }

    /// Fetches if the refs are older than `FETCH_INTERVAL_SECS`. Only call while holding `git_lock`.
    async fn fetch(&self) {
        let last = self.fetched.lock().unwrap().last;
        if self.due(last) {
            self.fetch_now().await;
        }
    }

    /// Makes sure the refs are from a fetch that started after `asked`. Waits out
    /// `SELECT_FETCH_GAP` rather than answering with older refs; if the remote cannot be asked, that
    /// is an error, not a reason to use them. Only call while holding `git_lock`.
    async fn fetch_since(&self, asked: Instant) -> Result<(), Error> {
        let last = self.fetched.lock().unwrap().last;
        if last.is_none_or(|last| last < asked) {
            if let Some(last) = last {
                let gap = SELECT_FETCH_GAP.min(Duration::from_secs(self.cfg.fetch_interval_secs));
                tokio::time::sleep(gap.saturating_sub(last.elapsed())).await;
            }
            self.fetch_now().await;
        }
        if self.fetched.lock().unwrap().failed {
            return Err(Error::Unreachable);
        }
        Ok(())
    }

    async fn fetch_now(&self) {
        {
            let mut f = self.fetched.lock().unwrap();
            f.last = Some(Instant::now());
            // stays set if the request is cancelled before the fetch is through
            f.failed = true;
        }
        if self.git(FETCH).await.is_err() {
            tracing::warn!("fetch failed, using the refs already known");
        } else {
            self.fetched.lock().unwrap().failed = false;
        }
        self.check_heads().await;
    }

    async fn resolve(&self, input: &RefInput) -> Result<String, Error> {
        let rev = match input {
            RefInput::Pr(n) => format!("refs/pull/{n}/head^{{commit}}"),
            RefInput::Branch(b) => format!("refs/heads/{b}^{{commit}}"),
            RefInput::Commit(c) => format!("{c}^{{commit}}"),
            RefInput::Clear => return Err(Error::NotFound),
        };
        let sha = self
            .git(&["rev-parse", "--verify", "--quiet", "--end-of-options", &rev])
            .await
            .map_err(|_| Error::NotFound)?;
        if !is_full_sha(&sha) {
            return Err(Error::NotFound);
        }
        if matches!(input, RefInput::Commit(_)) {
            let contains = self
                .git(&[
                    "for-each-ref",
                    "--count=1",
                    "--format=%(refname)",
                    "--contains",
                    &sha,
                    "refs/heads",
                    "refs/pull",
                ])
                .await
                .map_err(|_| Error::NotFound)?;
            if contains.is_empty() {
                return Err(Error::NotFound);
            }
        }
        Ok(sha)
    }

    async fn ensure_and_cleanup(&self, sha: &str, default: Option<&str>) -> Result<(), Error> {
        let key = (sha.to_string(), default.map(str::to_string));
        let hopeless = *self.hopeless.lock().unwrap() == Some(key.1.clone());
        if !self.stand_dir(sha).is_dir() && (hopeless || self.rejected.lock().unwrap().contains(&key)) {
            return Err(Error::Full);
        }
        let created = self.ensure_stand(sha).await?;
        self.touch(sha);
        if created {
            let settled = self.cleanup_locked(default, Some(sha)).await;
            if !self.stand_dir(sha).is_dir() {
                if settled {
                    self.rejected.lock().unwrap().insert(key);
                }
                return Err(Error::Full);
            }
        }
        Ok(())
    }

    /// Makes sure `stands/<sha>` exists. Returns true if it was created now.
    async fn ensure_stand(&self, sha: &str) -> Result<bool, Error> {
        if self.stand_dir(sha).is_dir() {
            self.adopt(sha);
            return Ok(false);
        }
        let listing = self
            .output(&["ls-tree", "-r", "-z", "--full-tree", "--end-of-options", sha], None)
            .await?;
        let entries = stand::parse_tree(&listing)?;
        self.prefetch(&stand::missing(&self.stands_dir, &entries)).await;
        let cat_file = command(Some(&self.git_dir), self.auth.as_ref());
        stand::fill_store(&self.stands_dir, &entries, cat_file).await?;
        let (dir, id) = (self.stands_dir.clone(), sha.to_string());
        tokio::task::spawn_blocking(move || stand::link(&dir, &id, &entries))
            .await
            .map_err(|_| Error::Unavailable)??;
        let t = now();
        self.state.lock().unwrap().stands.insert(
            sha.to_string(),
            StandInfo {
                created: t,
                last_access: t,
            },
        );
        self.save();
        Ok(true)
    }

    /// Fetches the missing blobs in one request, the way Git does it for a checkout; without this
    /// the blobless clone would ask the remote once per file. A failure only shows later, if a
    /// blob really is not there.
    async fn prefetch(&self, blobs: &[String]) {
        if blobs.is_empty() {
            return;
        }
        let args = [
            "-c",
            "fetch.negotiationAlgorithm=noop",
            "fetch",
            "origin",
            "--quiet",
            "--no-tags",
            "--no-write-fetch-head",
            "--recurse-submodules=no",
            "--filter=blob:none",
            "--stdin",
        ];
        let _ = self.output(&args, Some(blobs.join("\n") + "\n")).await;
    }

    /// Gives a stand directory without a `state.json` entry one, dated now, so that cleanup and
    /// the disk limit can remove it.
    fn adopt(&self, sha: &str) {
        let t = now();
        let info = StandInfo {
            created: t,
            last_access: t,
        };
        match self.state.lock().unwrap().stands.entry(sha.to_string()) {
            Entry::Vacant(e) => e.insert(info),
            Entry::Occupied(_) => return,
        };
        self.save();
        tracing::info!(stand = sha, "stand without entry adopted");
    }

    async fn remove_stand(&self, sha: &str) {
        let (dir, id) = (self.stands_dir.clone(), sha.to_string());
        let _ = tokio::task::spawn_blocking(move || stand::remove(&dir, &id)).await;
        self.state.lock().unwrap().stands.remove(sha);
        self.save();
        tracing::info!(stand = sha, "stand removed");
    }

    /// Applies `CLEANUP_DAYS`, `MAX_REFS` and `MAX_DISK_MB`. The default stand is kept; `new` is
    /// kept for days and count. If the disk limit cannot be met by removing other stands, the
    /// repository copy is discarded and fetched again, and only then `new` is removed. Returns false
    /// if that fetch failed, so the outcome may be different next time. Only call while holding
    /// `git_lock`.
    async fn cleanup_locked(&self, default: Option<&str>, new: Option<&str>) -> bool {
        // left by a process or request that stopped in the middle of `reclone`
        for name in ["repo.git.new", "repo.git.old"] {
            let _ = tokio::fs::remove_dir_all(self.cfg.data_dir.join(name)).await;
        }
        self.forget_missing();
        let protect: Vec<&str> = default.into_iter().chain(new).collect();
        let snapshot = self.state.lock().unwrap().clone();
        for sha in expired(&snapshot, now(), self.cfg.cleanup_days, self.cfg.max_refs, &protect) {
            self.remove_stand(&sha).await;
        }
        let limit = self.cfg.max_disk_mb.saturating_mul(1024 * 1024);
        let key = Some(default.map(str::to_string));
        // whether this run fetched the copy again, once it has tried
        let mut recloned = None;
        loop {
            if disk_usage(&self.cfg.data_dir).await <= limit {
                return true;
            }
            let snapshot = self.state.lock().unwrap().clone();
            if let Some(sha) = eviction_order(&snapshot, &protect).first() {
                self.remove_stand(sha).await;
                continue;
            }
            if recloned.is_none() && *self.hopeless.lock().unwrap() != key {
                recloned = Some(self.reclone().await);
                continue;
            }
            match new.filter(|n| Some(*n) != default && snapshot.stands.contains_key(*n)) {
                Some(sha) => self.remove_stand(sha).await,
                None => break,
            }
        }
        if recloned == Some(true) {
            tracing::error!("MAX_DISK_MB is too small for the default stand and the history of the repository");
            *self.hopeless.lock().unwrap() = key;
        }
        recloned != Some(false)
    }

    /// Discards the repository copy and fetches it again, which leaves the history without the file
    /// contents fetched since (the stands keep theirs in the store). The old copy is only removed
    /// once the new one is complete.
    async fn reclone(&self) -> bool {
        let new = self.cfg.data_dir.join("repo.git.new");
        let old = self.cfg.data_dir.join("repo.git.old");
        let fetched = match self.init_bare(&new).await {
            Ok(()) => git(Some(&new), self.auth.as_ref(), FETCH).await,
            Err(e) => Err(e),
        };
        // no await between the renames: a cancelled request cannot leave the service without a copy
        let swapped = fetched.is_ok()
            && std::fs::rename(&self.git_dir, &old).is_ok()
            && (std::fs::rename(&new, &self.git_dir).is_ok() || {
                let _ = std::fs::rename(&old, &self.git_dir);
                false
            });
        let _ = tokio::fs::remove_dir_all(if swapped { &old } else { &new }).await;
        if swapped {
            tracing::info!("repository copy discarded and fetched again");
        } else {
            tracing::warn!("repository copy kept: it could not be fetched again");
        }
        swapped
    }

    /// Drops state entries whose directory vanished (e.g. removed by hand).
    fn forget_missing(&self) {
        let mut st = self.state.lock().unwrap();
        st.stands
            .retain(|k, _| is_full_sha(k) && self.stands_dir.join(k).is_dir());
    }

    fn touch(&self, sha: &str) {
        let t = now();
        let changed = {
            let mut st = self.state.lock().unwrap();
            match st.stands.get_mut(sha) {
                // write at most once a minute per stand
                Some(i) if t.saturating_sub(i.last_access) >= 60 || i.last_access > t => {
                    i.last_access = t;
                    true
                }
                Some(i) => {
                    i.last_access = t;
                    false
                }
                None => false,
            }
        };
        if changed {
            self.save();
        }
    }

    fn save(&self) {
        let json = serde_json::to_vec_pretty(&*self.state.lock().unwrap()).unwrap_or_default();
        let tmp = self.state_file.with_extension("json.tmp");
        if std::fs::write(&tmp, json)
            .and_then(|_| std::fs::rename(&tmp, &self.state_file))
            .is_err()
        {
            tracing::warn!("cannot write state.json");
        }
    }

    async fn git(&self, args: &[&str]) -> Result<String, Error> {
        git(Some(&self.git_dir), self.auth.as_ref(), args).await
    }

    /// Like [`Repo::git`], but with the raw output and an optional input.
    async fn output(&self, args: &[&str], input: Option<String>) -> Result<Vec<u8>, Error> {
        run(command(Some(&self.git_dir), self.auth.as_ref()), args, input).await
    }
}

/// A Git call with the token set up, without arguments of its own.
fn command(dir: Option<&Path>, auth: Option<&Auth>) -> Command {
    let mut cmd = Command::new("git");
    cmd.env("GIT_ASKPASS", "/bin/false")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    if let Some(a) = auth {
        // no credential helper may store the token, no redirect may carry it elsewhere, and no
        // trace setting of the environment may print the request headers
        cmd.args(["-c", "credential.helper=", "-c", "http.followRedirects=false"])
            .env("GIT_ASKPASS", &a.askpass)
            .env("GIT_TOKEN_FILE", &a.token_file)
            .env(token::ORIGIN_VAR, &a.origin)
            .env_remove("GIT_TRACE_CURL")
            .env_remove("GIT_CURL_VERBOSE")
            .env_remove("GIT_TRACE_REDACT");
    }
    if let Some(d) = dir {
        cmd.arg("--git-dir").arg(d);
    }
    cmd
}

async fn git(dir: Option<&Path>, auth: Option<&Auth>, args: &[&str]) -> Result<String, Error> {
    let out = run(command(dir, auth), args, None).await?;
    Ok(String::from_utf8_lossy(&out).trim().to_string())
}

async fn run(mut cmd: Command, args: &[&str], input: Option<String>) -> Result<Vec<u8>, Error> {
    let cannot = |e: std::io::Error| {
        tracing::error!("cannot run git: {e}");
        Error::Unavailable
    };
    cmd.args(args).stdout(Stdio::piped()).stderr(Stdio::piped());
    if input.is_some() {
        cmd.stdin(Stdio::piped());
    }
    let mut child = cmd.spawn().map_err(cannot)?;
    // written while the output is read, so neither pipe can block the other
    let writer = child
        .stdin
        .take()
        .zip(input)
        .map(|(mut stdin, input)| tokio::spawn(async move { stdin.write_all(input.as_bytes()).await }));
    let out = child.wait_with_output().await.map_err(cannot)?;
    if let Some(w) = writer {
        let _ = w.await;
    }
    if !out.status.success() {
        // stderr goes only to the operator log, never to a page; REPO_URL holds no credentials (checked at startup)
        let err: String = String::from_utf8_lossy(&out.stderr).trim().chars().take(400).collect();
        let cmd = args.first().copied().unwrap_or("");
        if err.is_empty() {
            tracing::debug!(cmd, "git failed");
        } else {
            tracing::warn!(cmd, "git failed: {err}");
        }
        return Err(Error::Unavailable);
    }
    Ok(out.stdout)
}

/// Apparent size of all files below `dir` in bytes (symlinks not followed); a file with several
/// hard links counts once.
pub async fn disk_usage(dir: &Path) -> u64 {
    let dir = dir.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let mut total = 0u64;
        let mut seen = HashSet::new();
        let mut todo = vec![dir];
        while let Some(d) = todo.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else { continue };
            for e in rd.flatten() {
                let Ok(m) = e.path().symlink_metadata() else { continue };
                if m.is_dir() {
                    todo.push(e.path());
                } else if m.nlink() == 1 || seen.insert((m.dev(), m.ino())) {
                    total += m.len();
                }
            }
        }
        total
    })
    .await
    .unwrap_or(0)
}
