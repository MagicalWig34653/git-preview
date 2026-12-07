//! A stand is a plain directory of hard links into one shared file store, `stands/.store`, which
//! holds each file content of the repository once, named by its blob id. The store lives inside
//! `stands/` because hard links work only within one volume. All stored files are read-only: a
//! write would change every stand that links the file. Contents are the blobs as committed
//! (`.gitattributes` conversions are not applied).
use crate::refs::is_full_sha;
use crate::repo::Error;
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs::{self, Permissions};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

pub const STORE: &str = ".store";

/// One line of `git ls-tree -r -z --full-tree`.
pub struct Entry {
    mode: u32,
    blob: String,
    path: PathBuf,
}

impl Entry {
    const SYMLINK: u32 = 0o120000;
    const SUBMODULE: u32 = 0o160000;

    /// The blob this entry needs; a submodule has none.
    fn blob(&self) -> Option<&str> {
        (self.mode != Self::SUBMODULE).then_some(&self.blob)
    }

    /// Name in the store. The mode belongs to the file, not to the link, so an executable copy of
    /// the same content is a second file.
    fn stored_as(&self) -> String {
        match self.mode {
            0o100755 => format!("{}.x", self.blob),
            _ => self.blob.clone(),
        }
    }
}

/// Parses the tree listing. Refuses any path that would not stay inside the stand: Git does not
/// check tree entries on fetch.
pub fn parse_tree(listing: &[u8]) -> Result<Vec<Entry>, Error> {
    let line = |l: &[u8]| {
        let tab = l.iter().position(|b| *b == b'\t')?;
        let mut head = std::str::from_utf8(&l[..tab]).ok()?.split(' ');
        let mode = u32::from_str_radix(head.next()?, 8).ok()?;
        let blob = head.nth(1)?.to_string();
        let path = PathBuf::from(OsStr::from_bytes(&l[tab + 1..]));
        let safe = l[tab + 1..]
            .split(|b| *b == b'/')
            .all(|part| !part.is_empty() && part != b"." && part != b".." && !part.eq_ignore_ascii_case(b".git"));
        (safe && path.components().all(|c| matches!(c, Component::Normal(_)))).then_some(Entry { mode, blob, path })
    };
    listing
        .split(|b| *b == 0)
        .filter(|l| !l.is_empty())
        .map(|l| {
            line(l).ok_or_else(|| {
                tracing::warn!("unsafe or unreadable tree entry, stand refused");
                Error::Unavailable
            })
        })
        .collect()
}

/// The blobs of `entries` that are not in the store yet.
pub fn missing(stands: &Path, entries: &[Entry]) -> Vec<String> {
    let store = stands.join(STORE);
    let ids: BTreeSet<&str> = entries
        .iter()
        .filter(|e| !store.join(e.stored_as()).exists())
        .filter_map(Entry::blob)
        .collect();
    ids.into_iter().map(str::to_string).collect()
}

/// Writes the missing files into the store, streamed through one `git cat-file --batch`.
pub async fn fill_store(stands: &Path, entries: &[Entry], mut cat_file: Command) -> Result<(), Error> {
    let store = stands.join(STORE);
    let mut child = cat_file
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(failed)?;
    let mut ask = child.stdin.take().ok_or(Error::Unavailable)?;
    let mut answer = BufReader::new(child.stdout.take().ok_or(Error::Unavailable)?);
    for e in entries {
        let target = store.join(e.stored_as());
        let Some(blob) = e.blob().filter(|_| !target.exists()) else {
            continue;
        };
        ask.write_all(format!("{blob}\n").as_bytes()).await.map_err(failed)?;
        let mut head = String::new();
        answer.read_line(&mut head).await.map_err(failed)?;
        // "<id> blob <size>", or "<id> missing"
        let size: u64 = head
            .trim_end()
            .split_once(" blob ")
            .and_then(|(_, s)| s.parse().ok())
            .ok_or_else(|| failed(format!("blob {blob} not available")))?;
        // written aside and renamed, so a file in the store is always complete
        let part = store.join(format!("{blob}.part"));
        let _ = tokio::fs::remove_file(&part).await;
        let mut file = tokio::fs::File::create(&part).await.map_err(failed)?;
        let copied = tokio::io::copy(&mut (&mut answer).take(size), &mut file).await;
        if copied.map_err(failed)? != size {
            return Err(failed("cat-file ended early"));
        }
        file.flush().await.map_err(failed)?;
        answer.read_u8().await.map_err(failed)?; // newline after the content
        let mode = if e.mode == 0o100755 { 0o555 } else { 0o444 };
        file.set_permissions(Permissions::from_mode(mode))
            .await
            .map_err(failed)?;
        tokio::fs::rename(&part, &target).await.map_err(failed)?;
    }
    drop(ask);
    let _ = child.wait().await;
    Ok(())
}

/// Builds `stands/<sha>` from the store. It appears with one rename, complete or not at all.
pub fn link(stands: &Path, sha: &str, entries: &[Entry]) -> Result<(), Error> {
    static NUMBER: AtomicU64 = AtomicU64::new(0);
    let n = NUMBER.fetch_add(1, Ordering::Relaxed);
    let new = stands.join(format!(".new-{sha}-{n}"));
    let target = stands.join(sha);
    let build = || -> std::io::Result<()> {
        let store = stands.join(STORE);
        fs::create_dir(&new)?;
        // all directories first, symlinks last: nothing is ever created through a symlink
        for e in entries {
            let dir = match e.mode {
                Entry::SUBMODULE => Some(e.path.as_path()),
                _ => e.path.parent(),
            };
            if let Some(d) = dir {
                fs::create_dir_all(new.join(d))?;
            }
        }
        let (links, files): (Vec<&Entry>, Vec<&Entry>) = entries
            .iter()
            .filter(|e| e.blob().is_some())
            .partition(|e| e.mode == Entry::SYMLINK);
        for e in files {
            fs::hard_link(store.join(e.stored_as()), new.join(&e.path))?;
        }
        for e in links {
            let to = fs::read(store.join(e.stored_as()))?;
            std::os::unix::fs::symlink(std::ffi::OsString::from_vec(to), new.join(&e.path))?;
        }
        fs::rename(&new, &target)
    };
    let result = build();
    if result.is_err() {
        let _ = fs::remove_dir_all(&new);
    }
    result.map_err(failed)
}

/// Removes a stand (out of sight first, so it is never served half deleted) and then every stored
/// file that no stand links any more.
pub fn remove(stands: &Path, sha: &str) {
    let trash = stands.join(format!(".old-{sha}"));
    let dir = stands.join(sha);
    let _ = fs::remove_dir_all(&trash);
    let dir = if fs::rename(&dir, &trash).is_ok() { trash } else { dir };
    if let Err(e) = fs::remove_dir_all(dir) {
        tracing::warn!("cannot remove stand {sha}: {e}");
    }
    let Ok(stored) = fs::read_dir(stands.join(STORE)) else {
        return;
    };
    for f in stored.flatten() {
        if f.metadata().is_ok_and(|m| m.nlink() == 1) {
            let _ = fs::remove_file(f.path());
        }
    }
}

/// Run at startup: creates the store and removes what an interrupted build left. Without a store
/// the directory is from the version with `git worktree`; its stands are dropped and come back on
/// the next request.
pub fn prepare(stands: &Path) -> std::io::Result<()> {
    let old_layout = !stands.join(STORE).is_dir();
    for e in fs::read_dir(stands)?.flatten() {
        let name = e.file_name();
        let name = name.to_string_lossy();
        // only our own names: anything else in the directory is left alone
        if (old_layout && is_full_sha(&name)) || name.starts_with(".new-") || name.starts_with(".old-") {
            fs::remove_dir_all(e.path())?;
        }
    }
    fs::create_dir_all(stands.join(STORE))
}

fn failed(e: impl std::fmt::Display) -> Error {
    tracing::warn!("cannot build stand: {e}");
    Error::Unavailable
}
