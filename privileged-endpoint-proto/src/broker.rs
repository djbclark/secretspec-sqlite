//! The privileged hop: one read across the installed `sudo` boundary.
//!
//! This module deliberately shells out to the *unprivileged client*
//! (`/usr/local/bin/sudo-secretspec`) rather than to `sudo` directly. The
//! client already owns the NOPASSWD invocation, the service-user lookup, the
//! reason digesting, and the audit record. Re-implementing any of that here
//! would fork the trust path in two.

use secretspec_ipc::error::{ErrorKind, RpcError};
use std::path::Path;
use std::process::Stdio;
use tokio::process::Command;

/// Upper bound on a value read back over the pipe. The privileged vault holds
/// credentials, not payloads; a larger response means something is wrong, and
/// buffering it unbounded is how a compromised broker would exhaust us.
const MAX_VALUE_BYTES: usize = 64 * 1024;

/// Names that may be passed as `argv` to the client.
///
/// Upstream bounds a convention address component at 4096 bytes and nothing
/// else (`Address::validate`, `protocol.rs:737`), so a caller may legitimately
/// send `--help`, `-n`, or an empty string as the key. None of that reaches a
/// shell -- `Command::arg` does not go through one -- but it *is* parsed by the
/// client's own `clap`, which would silently turn a read into a different
/// operation. This guard is what stops that, and it is load-bearing.
fn is_safe_name(name: &str) -> bool {
    let mut characters = name.chars();
    matches!(characters.next(), Some('A'..='Z' | 'a'..='z' | '_'))
        && characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
        && name.len() <= 256
}

/// Reads one declared secret through the boundary.
///
/// Returns `Ok(None)` only for outcomes that are *known* to mean "no such
/// value". See the exit-code discussion below: today that set is empty, so
/// this function currently never reports a missing secret. That is a
/// deliberate fail-closed choice, not an oversight.
pub async fn get(client: &Path, name: &str, reason: &str) -> Result<Option<String>, RpcError> {
    if !is_safe_name(name) {
        return Err(RpcError::new(ErrorKind::InvalidParams));
    }

    let output = Command::new(client)
        .arg("get")
        .arg("--reason")
        .arg(reason)
        .arg(name)
        // A privileged read must never be able to consult the caller's stdin:
        // stdin here is the JSON-RPC wire, and handing it to a child would let
        // the child eat frames.
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        // Load-bearing for cancellation. The caller races this future against
        // the request's cancellation token; when the token wins, this future is
        // dropped, and `kill_on_drop` is what turns that drop into a dead
        // child. Without it a cancelled read would leave a privileged process
        // running with nobody waiting for its output.
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|_| RpcError::new(ErrorKind::Unavailable))?;

    if !output.status.success() {
        // Every non-zero code collapses to one opaque failure, on purpose.
        //
        // The client cannot currently tell us which happened: the broker exits
        // 1 for "has no value", for "is not resolved", and for a resolve error
        // (`broker.rs:960-978`), and a `sudo -n` denial also surfaces as 1.
        // Mapping 1 to `Missing` would report "this secret does not exist" to a
        // caller who was actually *denied* -- a security-relevant misreport, so
        // it is not done. Exit 2 is no better: the client uses it for argument
        // validation, for "cannot invoke broker", and for a broker/client
        // version skew alike (`main.rs:731-744`).
        //
        // This is the sharpest argument yet for the 0.20 rebase: on
        // `secretspec.provider/1` the failure is a structured `ErrorKind` on
        // the wire, and this ambiguity disappears rather than being decoded.
        return Err(RpcError::new(ErrorKind::OperationFailed));
    }

    if output.stdout.len() > MAX_VALUE_BYTES {
        return Err(RpcError::new(ErrorKind::MessageTooLarge));
    }

    // `String::from_utf8` reuses the `Vec`'s allocation, and the caller moves
    // the result straight into `SecretValue`, whose `Zeroizing` destructor then
    // covers that same allocation. No copy is left behind by this function.
    //
    // What it cannot cover: `Command::output` grows its pipe buffer as bytes
    // arrive, so an intermediate reallocation may leave a stale copy of the
    // value on the heap. That is inherent to bridging a secret through a
    // subprocess pipe, and it is a second reason the eventual client-to-broker
    // hop should be `secretspec-ipc` rather than text over stdout.
    let mut value =
        String::from_utf8(output.stdout).map_err(|_| RpcError::new(ErrorKind::OperationFailed))?;

    // The broker emits the value with `println!` (`broker.rs:962`), so exactly
    // one newline is protocol framing. A value that itself ends in a newline is
    // indistinguishable from one that does not -- pre-existing lossiness in the
    // text channel, inherited here, and fixed by the same rebase.
    if value.ends_with('\n') {
        value.truncate(value.len() - 1);
    }

    Ok(Some(value))
}

#[cfg(test)]
mod tests {
    use super::is_safe_name;

    #[test]
    fn the_name_guard_rejects_what_clap_would_reinterpret() {
        for name in ["--help", "-n", "--reason", "", "a b", "a/b", "a-b", "1abc"] {
            assert!(!is_safe_name(name), "{name} should have been rejected");
        }
    }

    #[test]
    fn the_name_guard_accepts_ordinary_declared_names() {
        for name in ["DATABASE_URL", "_private", "a", "GITHUB_TOKEN_2"] {
            assert!(is_safe_name(name), "{name} should have been accepted");
        }
    }

    #[test]
    fn the_name_guard_bounds_length() {
        assert!(is_safe_name(&"A".repeat(256)));
        assert!(!is_safe_name(&"A".repeat(257)));
    }
}
