# Upstream submission for the sqlite provider

The SQLite provider (target 0.22+) was submitted on October 10, 2026 in
[cachix/secretspec#487](https://github.com/cachix/secretspec/pull/487).
As of November 28, 2026, the PR is open and ready for review. Its head is
`djbclark:sqlite-provider` at `02aec7fe`, targeting `cachix/secretspec:main`.

This directory preserves the original two-patch series. The PR branch
also includes subsequent fixes and read-only history verification.

## Contents

| File | What it is |
| --- | --- |
| `0001-Add-a-sqlite-provider-with-opt-in-history.patch` | Provider, registry wiring, feature flag, `Cargo.lock`, CI feature list, changelog |
| `0002-Document-the-sqlite-provider.patch` | Provider doc page and every listing the upstream `AGENTS.md` checklist names |
| `PR.md` | The pull request title and body, including design notes and testing evidence |
| `REDUNDANT-AFTER-UPSTREAMING.md` | What in this fork and in `frdminc/sudo-secretspec` becomes redundant once the PR merges |

## Base commit

The series applies on `cachix/secretspec` `main` at `3d1c9ae`
("Warn about ignored unknown fields in secret declarations (#485)",
`Cargo.toml` version 0.21.1). It targets the 0.22 release and every
user-visible mention is labeled `0.22+`.

## Reproduce the original patch series

The archived series ends at `50d3e2b`. To apply it locally from the root of
this fork, use a separate worktree.

```bash
patch_dir="$PWD/upstream"
git worktree add -b sqlite-patch-series ../sqlite-patch-series 3d1c9ae
cd ../sqlite-patch-series
git am "$patch_dir"/000*.patch
cargo test --package secretspec -- provider::sqlite provider::disabled
```

## How the series was produced

The provider was ported from `frdminc/sudo-secretspec`
(`secretspec/src/provider/sqlite.rs`, written against SecretSpec 0.19.1) onto
upstream `main` following the shape of the Tailscale Setec provider commit
(`16581eb`), which is the most recent provider addition upstream. The port
replaced `SecretString` with the 0.21 `SecretBytes` contract (the `value`
column is `BLOB`), moved registration to the shared catalog, made the history
chain append private so `rusqlite` is not part of the public API, and added
tests for the bytes contract, the history switch, and chain verification.
