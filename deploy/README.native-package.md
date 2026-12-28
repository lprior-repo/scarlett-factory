# Offline native package review (opt-in)

To install and run the service, follow [the operator guide](../docs/operations.md).
This page covers only the release-bundle review.

This is a release-artifact checklist, not a service installer or a production
cutover. This checklist does not establish how Scarlett is deployed. Do not
reuse a deployed service's configuration or database to qualify this package.

## Local-only deployment rule

Never forward remote requests with a loopback `Host`. The loopback bind limits
which interface accepts connections, not the identity of the peer. A tunnel,
port forward or reverse proxy that supplies a local `Host` and no `Origin` can
make remote requests appear local.

## Standalone Dioxus package

With the locked Cargo dependencies cached and the Dioxus CLI, Wasm target
and jq installed, run the following from the repository root.

```bash
export CARGO_NET_OFFLINE=true
cargo build --release --locked -p scarlett-server --bin dev
binary=${CARGO_TARGET_DIR:-target}/release/dev
prefix=$(mktemp -d)
cargo run --locked --manifest-path tools/package/Cargo.toml --bin package-native -- --prefix "$prefix" --bin "$binary"
"$prefix/bin/dev" --build-mode
```

The server discovers the packaged Dioxus files under
`current/share/scarlett/studio` relative to the installed executable.
Run it from a clean directory with a dedicated database and encryption key.
A project-local UI or an explicit `SCARLETT_UI_DIST` can override the
installed assets. Repeating the packaging command switches the current
release and retains the previous one. This package contains the server and
UI only. `scripts/install-service.sh` installs the same two parts as a user
service. Both paths use `build-web` from `tools/package`.

The following receipt checklist describes a separate offline review bundle.

## Inputs and build receipt

Build the Rust `dev` server from `crates/scarlett-server/Cargo.toml` and the Dioxus web
application from `crates/scarlett-web/Cargo.toml` using the same clean source revision.
Record the commit, target, Rust and Dioxus CLI versions, root Cargo.lock
SHA-256 digest, and the exact build commands. Use locked builds. Verify the
server dependency closure offline at the recorded native target and the
web closure offline at `wasm32-unknown-unknown` before treating the build as
repeatable. Before an offline build, install the recorded Rust toolchain, Dioxus CLI
and `wasm32-unknown-unknown` target, and pre-cache all Cargo and Dioxus/Wasm build
dependencies. With `CARGO_NET_OFFLINE=true`, run `build-web` against the same clean
source revision used for the native binary. Record the exact command and tool
versions.

| Staged path | What belongs there |
| --- | --- |
| `bin/dev` | An executable copy of the native `dev` build. |
| `share/scarlett/studio/` | The **entire** Dioxus `release/web/public` output, preserving relative paths. |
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
2. Inspect the staged binary with `readelf -h -l -d bin/dev`. Record
   the architecture, ELF interpreter and declared shared libraries, and
   confirm the declared dependencies exist on the target. Do not infer that
   the binary is statically linked or use `ldd` on an untrusted release binary.
   The app's existing asset reader requires Linux `openat2`.
3. Check that the emitted `index.html` and loader refer only to bundled assets
   and that the referenced Wasm and CSS are present. The existing browser
   flow verifies Wasm loading and MIME type during a later isolated
   run; it does not verify package hashes or replace this step.

The native-only smoke harness selects an explicit binary and UI directory
with a cleared and rebuilt application environment and no usable PATH. The native-only
switch disables Node comparison. The harness does not publish an artifact:
it takes a caller-supplied dist, does not pin its content, and still uses a
disposable PostgreSQL instance for product routes. A passing bundle check is
not a product smoke pass. Health/readiness, explicit loopback lab execution,
and any future service change are separate decisions.

## Optional private PostgreSQL user service

For an existing socket-only PostgreSQL cluster installed at
`%h/.local/scarlett-pg/bin`, with data at `%h/.local/state/scarlett-pg/data`,
copy `systemd/examples/scarlett-pg.service` to
`~/.config/systemd/user/scarlett-pg.service`. Then copy `systemd/examples/private-postgres.conf` to
`~/.config/systemd/user/scarlett-native.service.d/private-postgres.conf`.

The examples use the private socket at
`%h/.local/state/scarlett-pg/socket` and port `54341`, and target the existing
`scarlett_native` database. They do not create a database, set a
password, or provision credentials. The drop-in is opt-in and leaves the
packaged unit unchanged. The drop-in does not set a connection string: the
existing application environment must point to this socket independently.

Stop both the standalone PostgreSQL instance managing that data directory and
any standalone instance of the application before handing over to systemd, so
only one PostgreSQL postmaster and one application instance run at a time.
Enable linger for unattended reboots and ensure `scarlett-native` is enabled,
in addition to enabling and starting the PostgreSQL unit:

```bash
loginctl enable-linger "$USER"
systemctl --user daemon-reload
systemctl --user enable --now scarlett-pg.service
systemctl --user enable --now scarlett-native.service
```

To roll back, restore the previous DB setup, including the previous
application environment, remove the drop-in and disable the PostgreSQL unit,
then reload and restart the application:

```bash
rm ~/.config/systemd/user/scarlett-native.service.d/private-postgres.conf
systemctl --user disable --now scarlett-pg.service
systemctl --user daemon-reload
systemctl --user restart scarlett-native.service
```
