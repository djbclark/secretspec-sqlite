//! Prototype: a privileged `secretspec.provider/1` endpoint.
//!
//! Exists to *prove* the claim in the fork's
//! `docs/design/upstream-ipc-v1-and-the-fork.md` rather than assert it: that a
//! privileged provider endpoint can be built entirely out of tree, against
//! upstream's public `secretspec-ipc` API, with no patching of upstream at all.
//! The evidence is mechanical -- this crate is not a member of the upstream
//! workspace, and building it leaves `git diff` empty in this checkout.
//!
//! The privilege mechanism is the process boundary itself. Upstream launches an
//! external provider endpoint as a stdio child; when that child is (or reaches)
//! a process running as the vault's service user, the calling user never opens
//! the vault files and never needs to.
//!
//! NOTHING may ever be written to stdout except protocol frames -- stdout *is*
//! the wire. Diagnostics go to stderr, and secret values go nowhere at all.

mod broker;
mod handler;

use handler::{Backend, PrivilegedEndpoint};
use secretspec_ipc::provider::serve_provider;
use secretspec_ipc::server::ServerConfig;
use std::path::PathBuf;

const USAGE: &str = "usage: sudo-secretspec-endpoint [--conformance | --client PATH]\n\
                     (the privileged path is opt-in; --client is normally\n\
                     /usr/local/bin/sudo-secretspec)";

/// No arguments means no privileged access.
///
/// This default is fail-closed by hard experience: the first version defaulted
/// to the installed client, and because the upstream conformance driver spawns
/// an endpoint with *no arguments*, running one case silently crossed the live
/// `sudo` boundary twice. Crossing the boundary must be something a caller asks
/// for explicitly, never something it gets by omission.
fn backend() -> Result<Backend, ()> {
    let mut arguments = std::env::args_os().skip(1);
    let backend = match arguments.next() {
        None => Backend::Conformance,
        Some(argument) if argument == "--conformance" => Backend::Conformance,
        Some(argument) if argument == "--client" => {
            Backend::Client(arguments.next().map(PathBuf::from).ok_or(())?)
        }
        Some(_) => return Err(()),
    };
    if arguments.next().is_some() {
        return Err(());
    }
    Ok(backend)
}

#[tokio::main]
async fn main() {
    let Ok(backend) = backend() else {
        eprintln!("{USAGE}");
        std::process::exit(2);
    };

    // Everything below this line is upstream's: framing, protocol and version
    // negotiation, capability gating, per-request deadlines, cancellation, and
    // orderly shutdown. The endpoint author writes none of it, which is what
    // makes "a first endpoint is three methods" true rather than optimistic.
    if serve_provider(
        tokio::io::stdin(),
        tokio::io::stdout(),
        PrivilegedEndpoint::new(backend),
        ServerConfig::default(),
    )
    .await
    .is_err()
    {
        std::process::exit(1);
    }
}
