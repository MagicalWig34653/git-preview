use git_preview::config::Config;
use git_preview::refs::{RefInput, Selection, parse};
use git_preview::state::{StandInfo, State, eviction_order, expired};

#[test]
fn refs_accepts_pr_commit_branch_and_clear() {
    assert_eq!(parse("pr-12"), Ok(RefInput::Pr(12)));
    assert_eq!(parse("9f8e7d6"), Ok(RefInput::Commit("9f8e7d6".into())));
    let full = "a".repeat(40);
    assert_eq!(parse(&full), Ok(RefInput::Commit(full.clone())));
    assert_eq!(parse("feat/menu"), Ok(RefInput::Branch("feat/menu".into())));
    assert_eq!(parse("main"), Ok(RefInput::Branch("main".into())));
    assert_eq!(parse("branch:abc1234"), Ok(RefInput::Branch("abc1234".into())));
    assert_eq!(parse("-"), Ok(RefInput::Clear));
    // short hex below 7 chars is a branch name, uppercase hex too
    assert_eq!(parse("abc"), Ok(RefInput::Branch("abc".into())));
}

#[test]
fn refs_rejects_dangerous_input() {
    for bad in [
        "",
        "..",
        "a..b",
        "../etc",
        "feat/../x",
        "-rf",
        "--upload-pack=x",
        "a@{1}",
        "with space",
        "line\nbreak",
        "nul\0",
        "tab\t",
        "x~1",
        "x^",
        "x:y",
        "x?",
        "x*",
        "x[",
        "back\\slash",
        "/lead",
        "trail/",
        "dou//ble",
        "x.lock",
        "x.",
        ".hidden",
        "feat/.hidden",
        "@",
        "pr-",
        "pr-12345678",
        "branch:",
        "branch:..",
        &"b".repeat(101),
    ] {
        assert!(parse(bad).is_err(), "must reject {bad:?}");
    }
    // 41 hex chars is not a commit, and as a branch name it is still allowed only if valid: it is.
    assert_eq!(parse(&"a".repeat(41)), Ok(RefInput::Branch("a".repeat(41))));
}

#[test]
fn cookie_keeps_commit_or_branch() {
    let sha = "a".repeat(40);
    assert_eq!(Selection::from_cookie(&sha), Some(Selection::Commit(sha.clone())));
    for name in ["main", "feat/menu", "a;b,c\"d%e=ü"] {
        let value = Selection::Branch(name.into()).cookie_value();
        assert!(
            value.bytes().all(|b| b.is_ascii_graphic() && !b";,\"\\".contains(&b)),
            "{value}"
        );
        assert_eq!(Selection::from_cookie(&value), Some(Selection::Branch(name.into())));
    }
    for bad in [
        "",
        "abc1234",
        "branch:",
        "branch:..",
        "branch:x%20y",
        "branch:%FF",
        "../../etc",
    ] {
        assert_eq!(Selection::from_cookie(bad), None, "{bad}");
    }
}

fn st(entries: &[(&str, u64)]) -> State {
    let mut s = State::default();
    for (k, t) in entries {
        s.stands.insert(
            k.to_string(),
            StandInfo {
                created: *t,
                last_access: *t,
            },
        );
    }
    s
}

#[test]
fn cleanup_days_and_max_refs() {
    let day = 86_400;
    let now = 100 * day;
    let s = st(&[
        ("old", now - 8 * day),
        ("mid", now - 2 * day),
        ("new", now),
        ("main", now - 30 * day),
    ]);
    // CLEANUP_DAYS=7: only "old" (main protected)
    assert_eq!(expired(&s, now, 7, 20, &["main"]), vec!["old".to_string()]);
    // MAX_REFS=2 after removing "old": 3 left (main, mid, new) → remove least recent unprotected: "mid"
    assert_eq!(
        expired(&s, now, 7, 2, &["main"]),
        vec!["old".to_string(), "mid".to_string()]
    );
    // MAX_REFS=1 with two protected: protected are kept even above the limit
    assert_eq!(
        expired(&s, now, 7, 1, &["main", "new"]),
        vec!["old".to_string(), "mid".to_string()]
    );
    // nothing to do
    assert!(expired(&s, now, 365, 20, &[]).is_empty());
}

#[test]
fn eviction_order_is_least_recently_used_first() {
    let s = st(&[("a", 30), ("b", 10), ("c", 20), ("main", 1)]);
    assert_eq!(eviction_order(&s, &["main"]), vec!["b", "c", "a"]);
}

#[test]
fn config_reads_env_with_defaults_and_rejects_bad_values() {
    let env = |pairs: &'static [(&'static str, &'static str)]| {
        move |k: &str| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string())
    };
    assert!(Config::from_lookup(env(&[])).is_err(), "REPO_URL is required");
    let c = Config::from_lookup(env(&[("REPO_URL", "https://example.com/site.git")])).unwrap();
    assert_eq!(
        (c.default_ref.as_str(), c.ref_param.as_str(), c.cookie_name.as_str()),
        ("main", "git", "preview_ref")
    );
    assert_eq!((c.max_refs, c.cleanup_days, c.max_disk_mb), (20, 7, 2048));
    assert!(Config::from_lookup(env(&[("REPO_URL", "x"), ("MAX_REFS", "zwanzig")])).is_err());
    assert!(Config::from_lookup(env(&[("REPO_URL", "x"), ("DEFAULT_REF", "../x")])).is_err());
    assert!(Config::from_lookup(env(&[("REPO_URL", "x"), ("DOCROOT_SUBDIR", "a/../b")])).is_err());
}
