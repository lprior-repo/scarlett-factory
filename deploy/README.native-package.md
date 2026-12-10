# Offline native package review (opt-in)

This is a release-artifact checklist, not a service installer or a production
cutover. The current `scarlett.service` still starts `npm run dev`. Do not
change that unit or reuse its environment or database to qualify this package.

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
