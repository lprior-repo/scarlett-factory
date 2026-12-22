# Quint checks

Run commands from `rust/verified-factory`. The optional MBT tests require a
Quint CLI on `PATH`. Quint `0.35.0` was used for the recorded checks. To install
it outside the repository, use a temporary prefix (or another ignored local
directory); this does not add generated files to the project:

```sh
QUINT_HOME="$(mktemp -d)"
npm install --prefix "$QUINT_HOME" @informalsystems/quint@0.35.0
export QUINT_HOME
export PATH="$QUINT_HOME/node_modules/.bin:$PATH"
```

Typecheck both specs and run bounded simulations that explicitly check their
`safety` invariant:

```sh
quint typecheck specs/control_plane.qnt
quint typecheck specs/lease_pool.qnt
quint run specs/control_plane.qnt --backend typescript --main control_plane_small \
  --invariant safety --seed 0x5ca11e --max-samples 100 --max-steps 100 --verbosity 2
quint run specs/lease_pool.qnt --backend typescript --main lease_pool_3 \
  --invariant safety --seed 0x1ea5e --max-samples 100 --max-steps 100 --verbosity 2
```

The recorded simulations reported `[ok] No violation found` and `Checked
invariants: safety`. They are bounded randomized simulations, not proofs.

Run the optional MBT suites with a working Quint evaluator:

```sh
cargo test --locked -p conformance --features quint-mbt
```

Quint defaults to its Rust evaluator, which may need to fetch a matching
evaluator release. If that fetch is unavailable, the tests can use Quint's
TypeScript evaluator by placing a local wrapper first on `PATH`. The wrapper
adds `--backend typescript` only to `quint run`, which is the command invoked by
`quint-connect`:

```sh
mkdir -p "$QUINT_HOME/bin"
cat > "$QUINT_HOME/bin/quint" <<'SH'
#!/bin/sh
if [ "$1" = run ]; then
  shift
  exec "$QUINT_HOME/node_modules/.bin/quint" run --backend typescript "$@"
fi
exec "$QUINT_HOME/node_modules/.bin/quint" "$@"
SH
chmod +x "$QUINT_HOME/bin/quint"
export PATH="$QUINT_HOME/bin:$PATH"
cargo test --locked -p conformance --features quint-mbt
```

Both MBT suites passed 500 traces each with Quint 0.35.0 using that wrapper.
The TypeScript backend supports simulation and replay, not proof. Quint also
offers `quint verify --backend veil`; Veil was not installed for these checks.
