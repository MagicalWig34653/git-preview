//! git-preview: serve any Git ref of one repository, selected via `?git=<ref>` and a cookie.
pub mod config;
mod fastcgi;
mod php;
pub mod refs;
pub mod repo;
pub mod server;
pub mod stand;
pub mod state;
pub mod token;
