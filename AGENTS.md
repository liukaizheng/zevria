Zevria is evolving rapidly. **Everything is allowed to break.** Whether the Rust API, event protocol, transcript format, and any other interfaces or data formats may change freely; backward compatibility is not required.

Ensure that all changes preserve the provider’s cacheable prompt prefix.

Always run Cargo commands in release mode (`--release` where supported); commands without build profiles, such as `cargo fmt`, are exempt.

Never spawn raw `std::process::Command` or `tokio::process::Command` directly in production code without applying `zevria_foundation`'s Windows console policy, and never hardcode `CREATE_NO_WINDOW` at individual call sites. For async non-interactive subprocesses, spawn via `zevria_foundation::process::ProcessTree::spawn` or `zevria_foundation::process::bounded_output` (or `zevria_foundation::windows_process::Job::spawn` for job-supervised tools); for synchronous captured `std::process::Command` calls, configure them with `zevria_foundation::windows_process::configure_captured_std_command(&mut command)` under `#[cfg(windows)]` before executing.
