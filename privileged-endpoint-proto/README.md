# Prototype: a privileged `secretspec.provider/1` endpoint

Scratch prototype for [frdminc/sudo-secretspec#2][issue]. It exists to turn one
asserted claim into a demonstrated one:

> A privileged provider endpoint can be built entirely out of tree, against
> upstream's public `secretspec-ipc` API, with **no patching of upstream**.

## The proof is mechanical

This crate declares its own `[workspace]` table, so it is **not** a member of
the upstream workspace. It depends on exactly one upstream crate, by path,
through its public API. Building and testing it leaves the upstream tree
untouched:

```console
$ git -C .. diff --stat        # empty
$ git -C .. status --porcelain
?? privileged-endpoint-proto/
```

One untracked directory, and no diff. That is the entire footprint.

## What the endpoint is

`ProviderHandler` with three methods — `capabilities`, `initialize`,
`resolve_address` — plus `get`. Everything else on the trait defaults to
`CapabilityRequired`, and framing, version negotiation, capability gating,
per-request deadlines, cancellation, and orderly shutdown all come from
`serve_provider`. The "a first endpoint is three methods" claim holds.

The privilege mechanism is the process boundary. Upstream launches an external
provider endpoint as a **stdio child**; the child crosses the installed
NOPASSWD `sudo` path to the vault. The calling user never opens the vault file.

Design choices worth reading the source for (`src/handler.rs`):

- **`initialize` is caller-supplied, so almost all of it is dropped.** `uri`,
  `base_dir`, and `credentials` carry no authority here; the vault location
  comes from root-owned config on the far side of `sudo`. This is the
  trust-domain distinction made concrete.
- **`reason` is mandatory.** Upstream gives each provider session exactly one
  reason and isolates sessions by it, which lines up with this fork's rule that
  no privileged read happens without one.
- **`project` and `profile` are not part of the address.** The privileged vault
  is one system-scoped namespace with a root-owned manifest. `resolve_address`
  exists so the caller can *see* that happen rather than guess.
- **The advertised capability set is read-only** (`resolve_address` + `get`),
  which is the smallest set upstream's `validate_capabilities` accepts. Writes
  are refused by upstream before reaching this code — no policy branch of ours.

## Running it

```console
# Build the endpoint (nothing else in the workspace is needed).
cargo build --manifest-path privileged-endpoint-proto/Cargo.toml

# Build upstream's conformance driver. On macOS this needs the patch below.
cargo build -p secretspec-ipc-conformance --bin ipc-provider-conformance-driver

# Run the checked-in upstream case against the prototype.
"$CARGO_TARGET_DIR"/debug/ipc-provider-conformance-driver \
  --implementation endpoint \
  --endpoint "$CARGO_TARGET_DIR"/debug/sudo-secretspec-endpoint \
  < conformance/ipc/cases/provider-lifecycle.json
```

Expected transcript:

```json
{"case":"provider.lifecycle","events":[{"kind":"initialized"},{"kind":"cancelled"},{"kind":"deadline_exceeded"},{"kind":"terminal"},{"kind":"closed"}]}
```

Verified by mutation, not just by a green result: replacing the `__BLOCK__`
branch in `get` with `if false` makes the driver fail with *"provider
cancellation did not produce one cancelled terminal"* (exit 1). The pass
depends on the behavior it claims to test.

`provider.operations`, `provider.errors`, and the two `wire.*` cases are not
run. They need the harness affordances upstream's reference endpoint carries
(one-shot magic keys, `--fragment-init`, `--reject-init`), which are unrelated
to the no-patching claim.

## Findings

**1. Upstream's conformance suite cannot be built on macOS.**
`libsecretspec-ipc/src/process_posix.c:237` calls `sigtimedwait` under a plain
`#ifndef _WIN32`. That function does not exist on Darwin — it is absent from
every SDK header *and* from `libSystem`, so this is a link failure as well as a
compile error, not a strict-mode warning. It fails the build of
`secretspec-ipc-conformance`, whose `build.rs` compiles the pure-C client.

`upstream-macos-sigtimedwait.patch` holds a portable fix: `sigpending` followed
by `sigwait`, which cannot block because SIGPIPE from this thread's own `write`
is thread-directed. Kept as a patch file rather than applied, so the
no-patching claim above stays literally true. Worth offering upstream on #362 —
the same lane as our #377.

**2. The client-to-broker text channel cannot distinguish "missing" from
"denied".** The broker exits 1 for *has no value*, for *is not resolved*, and
for a resolve error alike (`broker.rs:960-978`), and a `sudo -n` denial also
surfaces as 1. So `src/broker.rs` maps every non-zero exit to one opaque
`OperationFailed` — mapping 1 to `Missing` would tell a caller a secret does
not exist when it was actually *denied*. The consequence is that this endpoint
currently can never report a genuinely absent secret. Fail-closed on purpose.

**3. The same channel loses a trailing newline.** The broker prints with
`println!` (`broker.rs:962`), so exactly one `\n` is framing and a value ending
in a newline is indistinguishable from one that does not.

Findings 2 and 3 are the sharpest available argument for the 0.20 rebase item
in the design doc: on `secretspec.provider/1` the failure is a structured
`ErrorKind` and the value is a byte-exact JSON string, so both defects
*disappear* rather than needing to be decoded.

**4. Upstream bounds an address key at 4096 bytes and nothing else**
(`Address::validate`, `protocol.rs:737`). A caller may legitimately send
`--help` or `-n` as the key. Nothing reaches a shell, but it *is* parsed by the
client's own `clap`, which would quietly turn a read into a different
operation. `is_safe_name` in `src/broker.rs` is what stops that, and it is
load-bearing for any endpoint author bridging to a CLI.

**5. Defaulting to the live boundary was a mistake, caught in the act.** The
first version used the installed client when given no arguments. Upstream's
driver spawns an endpoint with *no arguments*, so the first conformance run
crossed the live `sudo` boundary twice and the case passed for the wrong reason
— the subprocess was merely slow enough to look like a blocked request.
No-arguments now means no privileged access, and the privileged path is opt-in
via `--client PATH`.

## Not done yet

Wiring to a real vault and `sudo` end to end. `--client` implements it and its
cancellation path kills the child (`kill_on_drop`), but it has not been run
against the live boundary.

[issue]: https://github.com/frdminc/sudo-secretspec/issues/2
