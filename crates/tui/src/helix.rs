//! Fail closed before taking ownership of the terminal. On hx 25.07.1,
//! `:set-option shell` redirects live bindings, and `:cd` followed by
//! `:config-reload` can merge a different local shell into `-c`. Neither
//! version detection nor an initial config check protects later captures.
//! No currently verified build provides an immutable direct transport.
pub(crate) const UNAVAILABLE: &str = "Helix capture unavailable: no verified build keeps the selection adapter isolated after configuration changes. Use Desktop Quick Open to add quotes. Your draft is unchanged.";
