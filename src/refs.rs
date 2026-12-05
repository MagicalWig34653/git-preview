//! Syntax check of the `?git=` value. No I/O. Whatever passes here is still only used after it
//! matched a ref that exists in the remote.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefInput {
    /// `pr-<n>` → `refs/pull/<n>/head`
    Pr(u32),
    /// 7 to 40 lowercase hex chars
    Commit(String),
    /// branch name → `refs/heads/<name>`
    Branch(String),
    /// `-` → clear the cookie
    Clear,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidRef;

pub fn parse(input: &str) -> Result<RefInput, InvalidRef> {
    if input == "-" {
        return Ok(RefInput::Clear);
    }
    if let Some(n) = input.strip_prefix("pr-") {
        if (1..=7).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit()) {
            return n.parse().map(RefInput::Pr).map_err(|_| InvalidRef);
        }
        return Err(InvalidRef);
    }
    if is_commit(input) {
        return Ok(RefInput::Commit(input.to_string()));
    }
    let name = input.strip_prefix("branch:").unwrap_or(input);
    if valid_branch(name) {
        Ok(RefInput::Branch(name.to_string()))
    } else {
        Err(InvalidRef)
    }
}

pub fn is_commit(s: &str) -> bool {
    (7..=40).contains(&s.len()) && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn is_full_sha(s: &str) -> bool {
    s.len() == 40 && is_commit(s)
}

/// Rules of `git check-ref-format --branch`, a bit stricter (no leading `-` or `.`, max 100 chars).
fn valid_branch(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 100
        && name != "@"
        && !name.starts_with(['-', '/'])
        && !name.ends_with(['/', '.'])
        && !name.ends_with(".lock")
        && !name.contains("..")
        && !name.contains("@{")
        && !name.contains("//")
        && !name.split('/').any(|c| c.starts_with('.') || c.ends_with(".lock"))
        && name
            .chars()
            .all(|c| !c.is_control() && !matches!(c, ' ' | '~' | '^' | ':' | '?' | '*' | '[' | '\\'))
}
