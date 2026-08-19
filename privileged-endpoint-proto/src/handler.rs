//! The endpoint itself: three methods, and a set of refusals.

use crate::broker;
use async_trait::async_trait;
use secretspec_ipc::error::{ErrorKind, RpcError};
use secretspec_ipc::protocol::provider::{
    self as wire, Address, Coordinates, InitializeApplication, Metadata, Persistence,
    ResolveAddressResult,
};
use secretspec_ipc::provider::{ProviderHandler, SecretValue};
use secretspec_ipc::server::{RequestContext, RpcResult};
use std::path::PathBuf;
use std::sync::OnceLock;

/// Where a `provider.get` actually goes.
pub enum Backend {
    /// No privileged access whatsoever. Serves the upstream conformance cases,
    /// which address a fictional in-memory store and only need the session
    /// lifecycle to behave.
    Conformance,
    /// Every read crosses the installed `sudo` boundary via the unprivileged
    /// client at this path.
    Client(PathBuf),
}

pub struct PrivilegedEndpoint {
    backend: Backend,
    /// The audit reason for this session, captured once at `initialize`.
    ///
    /// Upstream gives every provider session exactly one reason and isolates
    /// sessions by it (`provider-session-isolation.json`), which lines up with
    /// this fork's rule that no privileged read happens without one.
    reason: OnceLock<String>,
}

impl PrivilegedEndpoint {
    pub fn new(backend: Backend) -> Self {
        Self {
            backend,
            reason: OnceLock::new(),
        }
    }

    /// The declared name a caller's address refers to.
    ///
    /// The privileged vault is a single system-scoped namespace with a
    /// root-owned manifest, so `project` and `profile` carry no authority and
    /// are not part of the address. Discarding them is not a shortcut: it is
    /// the trust-domain distinction made concrete, and `resolve_address` exists
    /// precisely so the caller can see it happen instead of guessing.
    fn declared_name(address: &Address) -> String {
        match address {
            Address::Convention { key, .. } => key.clone(),
            Address::Native { coordinates } => coordinates.item.clone(),
        }
    }
}

#[async_trait]
impl ProviderHandler for PrivilegedEndpoint {
    /// Exactly the mediated surface, and nothing more.
    ///
    /// Every method left out of this list is answered by upstream with
    /// `CapabilityRequired` before it ever reaches this type, so "the boundary
    /// is read-only" needs no policy branch of ours to enforce. Upstream's
    /// `validate_capabilities` requires `resolve_address` plus at least one of
    /// get/exists/set, so this is the smallest legal set that can read.
    fn capabilities(&self) -> Vec<String> {
        vec![
            wire::method::RESOLVE_ADDRESS.to_string(),
            wire::method::GET.to_string(),
        ]
    }

    async fn initialize(
        &self,
        _context: &RequestContext,
        application: InitializeApplication,
    ) -> RpcResult<Metadata> {
        // A read without a reason is not a read this boundary performs.
        let reason = application
            .reason
            .as_deref()
            .map(str::trim)
            .filter(|reason| !reason.is_empty())
            .ok_or_else(|| RpcError::new(ErrorKind::InvalidParams))?;

        // The caller does not get to hand a privileged endpoint credentials.
        // There is nothing for them to unlock -- authority here comes from the
        // service user's ownership of the vault file -- so accepting them would
        // only create the impression that they matter.
        if !application.credentials.is_empty() {
            return Err(RpcError::new(ErrorKind::InvalidParams));
        }

        // `application.uri` and `application.base_dir` are read and then
        // deliberately dropped. This is the single most important line in the
        // prototype: upstream's `initialize` is caller-supplied, and a
        // privileged endpoint that derived its vault path, manifest, or profile
        // from it would hand the caller exactly the authority the boundary
        // exists to withhold. The vault location comes from root-owned config
        // on the far side of `sudo`, never from this frame.

        self.reason
            .set(reason.to_string())
            .map_err(|_| RpcError::new(ErrorKind::Conflict))?;

        Ok(Metadata {
            // Must echo the requested scheme: upstream rejects a mismatch with
            // `Conflict` (`provider.rs:196-198`), so an endpoint cannot insist
            // on its own name here.
            name: application.scheme.clone(),
            display_uri: format!("{}://system", application.scheme),
            // Only `item` is addressable. `field`/`vault`/`section` have no
            // meaning in a flat system vault; `version` is the natural hook for
            // the sqlite provider's opt-in history once that lands upstream.
            supported_coordinates: Vec::new(),
            generated_value_persistence: Persistence::Persist,
            prompted_value_persistence: Persistence::Persist,
            storage_identity: format!("{}://system", application.scheme),
            entry_container_identity: format!("{}://system", application.scheme),
            // Withheld on purpose. The vault path is not a secret, but telling
            // an unprivileged caller where the file it cannot open lives buys
            // it nothing and costs a little reconnaissance.
            physical_store_path: None,
        })
    }

    async fn resolve_address(
        &self,
        _context: RequestContext,
        address: Address,
    ) -> RpcResult<ResolveAddressResult> {
        Ok(ResolveAddressResult {
            coordinates: Coordinates {
                item: Self::declared_name(&address),
                field: None,
                vault: None,
                section: None,
                version: None,
            },
        })
    }

    async fn get(
        &self,
        context: RequestContext,
        address: Address,
    ) -> RpcResult<Option<SecretValue>> {
        let name = Self::declared_name(&address);
        match &self.backend {
            Backend::Conformance => {
                // The conformance suite drives cancellation and deadline
                // handling through a key that never completes.
                if name == "__BLOCK__" {
                    context.cancellation.cancelled().await;
                    return Err(RpcError::new(ErrorKind::Cancelled));
                }
                Ok(None)
            }
            Backend::Client(client) => {
                let reason = self
                    .reason
                    .get()
                    .ok_or_else(|| RpcError::new(ErrorKind::Internal))?;
                // A cancelled read must actually stop crossing the boundary,
                // not merely stop being awaited. Losing this race drops the
                // broker future, and `kill_on_drop` reaps the child with it.
                tokio::select! {
                    biased;
                    () = context.cancellation.cancelled() => {
                        Err(RpcError::new(ErrorKind::Cancelled))
                    }
                    result = broker::get(client, &name, reason) => {
                        Ok(result?.map(SecretValue::new))
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn convention(key: &str) -> Address {
        Address::Convention {
            project: "payments".into(),
            profile: "production".into(),
            key: key.into(),
        }
    }

    #[test]
    fn the_advertised_surface_is_read_only_and_legal() {
        let endpoint = PrivilegedEndpoint::new(Backend::Conformance);
        let capabilities = endpoint.capabilities();
        assert!(wire::validate_capabilities(&capabilities).is_ok());
        for write in [
            wire::method::SET,
            wire::method::SET_EXPIRING,
            wire::method::DELETE,
            wire::method::CLEAR,
        ] {
            assert!(
                !capabilities.iter().any(|capability| capability == write),
                "{write} must not be advertised"
            );
        }
    }

    #[test]
    fn project_and_profile_are_not_part_of_the_address() {
        assert_eq!(
            PrivilegedEndpoint::declared_name(&convention("TOKEN")),
            "TOKEN"
        );
        let other = Address::Convention {
            project: "unrelated".into(),
            profile: "development".into(),
            key: "TOKEN".into(),
        };
        assert_eq!(
            PrivilegedEndpoint::declared_name(&other),
            PrivilegedEndpoint::declared_name(&convention("TOKEN"))
        );
    }
}
