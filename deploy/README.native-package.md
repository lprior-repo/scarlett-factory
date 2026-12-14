# Offline native package review (opt-in)

This is a release-artifact checklist, not a service installer or a production
cutover. This checklist does not establish how Scarlett is deployed. Do not
reuse a deployed service's configuration or database to qualify this package.

## Standalone Dioxus package

With the locked Cargo dependencies cached and the Dioxus CLI, Wasm target
and jq installed, run the following from the repository root.

```bash
export CARGO_NET_OFFLINE=true
binary=$(rust/parity/launch-native-release.sh --build-only)
prefix=$(mktemp -d)
scripts/package-native.sh --prefix "$prefix" --bin "$binary"
"$prefix/bin/dev" --build-mode
```

The server discovers the packaged Dioxus files under
`current/share/scarlett/studio` relative to the installed executable.
Run it from a clean directory with a dedicated database and encryption key.
A project-local UI or an explicit `MASTRACODE_UI_DIST` can override the
installed assets. Repeating the packaging command switches the current
release and retains the previous one. This package contains the server and
UI only. The user service installer also builds both workers. Both paths
use `scripts/build-web.sh`.

Packaged releases record the exact `gitlab_authoring_retry_sidecar=0|1`
capability emitted by the binary, the binary's SHA-256 digest, and a digest
binding those two values together.
`package-native.sh` permits forward activation to a sidecar-capable release
and same-capability replacement. It rejects sidecar downgrades because this
standalone path cannot quiesce the configured producers or run the database
compatibility preflight. The package prefix can be arbitrary; the user
service installer manages only `$HOME/.local/lib/scarlett-native` and does
not provide rollback for an arbitrary package prefix.

The systemd installer only guards its three registered user services. For a
sidecar-capable to unsupported rollback it checks capability metadata, applies
a runtime mask, stops the server and both workers, verifies they stopped,
checks for lingering processes inside the release tree, then runs the current
binary's database preflight through a transient user service that receives
the configured `native.env` as an EnvironmentFile before changing symlinks.
The capability digest is checked against the release binary, and a binary
that reports a capability must match the manifest token. It restores service
activation state on failure. A downgrade target without a verifiable
capability manifest is rejected; a sidecar-capable forward activation can
proceed from a legacy current release. Independently launched processes
outside the managed release tree cannot be excluded by this guard;
deployments using them must be stopped separately and are not covered by the
installer guarantee.

The following receipt checklist describes a separate offline review bundle.

## Inputs and build receipt

Build the Rust `dev` server from `rust/app/Cargo.toml` and the Dioxus web
application from `rust/web/Cargo.toml` using the same clean source revision.
Record the commit, target, Rust and Dioxus CLI versions, both Cargo lockfile
SHA-256 digests, and the exact build commands. Use locked builds. Verify the
server dependency closure offline at the recorded native target and the
web closure offline at `wasm32-unknown-unknown` before treating the build as
repeatable. The browser build step is documented in
[the Dioxus browser acceptance guide](../rust/parity/README.md#dioxus-browser-acceptance).

| Staged path | What belongs there |
| --- | --- |
| `bin/scarlett-native` | An executable copy of the native `dev` build. |
| `share/scarlett/ui/` | The **entire** Dioxus `release/web/public` output, preserving relative paths. |
| `BUILD-PROVENANCE.txt` | Build facts and a target Linux prerequisite inventory. |
| `MANIFEST.sha256` | SHA-256 entries for the binary, all UI files, and build provenance. Paths are relative to the bundle root. |

Do not stage dotfiles, checkout sources, credentials, database files,
`node_modules`, or systemd units. Use regular files in a new bundle directory,
not symlinks to a checkout. Include `index.html` and all its generated asset
closure, including browser JavaScript, Wasm, and CSS. Browser JavaScript does
not imply an npm or Node server dependency.

## Qualification without starting the service

1. Compare the manifest path set with the actual staged path set, excluding
   only the manifest itself, then run `sha256sum --check --strict MANIFEST.sha256`
   from the bundle root. Verify again after relocating the bundle. A checksum
   receipt is not a package signature.
2. Inspect the staged binary with `readelf -h -l -d bin/scarlett-native`. Record
   the architecture, ELF interpreter and declared shared libraries, and
   confirm the declared dependencies exist on the target. Do not infer that
   the binary is statically linked or use `ldd` on an untrusted release binary.
   The app's existing asset reader requires Linux `openat2`.
3. Check that the emitted `index.html` and loader refer only to bundled assets
   and that the referenced Wasm and CSS are present. The existing browser
   parity flow verifies Wasm loading and MIME type during a later isolated
   run; it does not verify package hashes or replace this step.

The native-only smoke harness selects an explicit binary and UI directory
with a cleared and rebuilt application environment and no usable PATH. The native-only
switch disables Node comparison. The harness does not publish an artifact:
it takes a caller-supplied dist, does not pin its content, and still uses a
disposable PostgreSQL instance for product routes. A passing bundle check is
not a product smoke pass. Health/readiness, explicit loopback lab execution,
and any future service change are separate decisions.
