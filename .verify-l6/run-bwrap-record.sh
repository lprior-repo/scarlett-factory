#!/bin/bash
# Usage: run-bwrap.sh REPLAY_SCRIPT ORIG_ROOT FIXTURE CANDIDATE
exec bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --bind /home/lewis/.cache/tmp/sr.B5YDh2/lab/original /home/lewis/.cache/tmp/sr.B5YDh2/lab/original \
  --bind /home/lewis/src/isoloated/IntegratorL6-gate2/.verify-l6 /home/lewis/src/isoloated/IntegratorL6-gate2/.verify-l6 --bind /home/lewis/src/isoloated/IntegratorL6-gate2/.verify-l6/tmp /tmp --proc /proc --dev /dev \
  --setenv PATH /usr/local/bin:/usr/bin:/bin --setenv HOME /home/lewis/src/isoloated/IntegratorL6-gate2/.verify-l6/home --setenv TMPDIR /tmp \
  --setenv RECORDER /home/lewis/.local/share/mise/installs/node/20.20.2/lib/node_modules/rust-anything/node_modules/rust-anything-linux-x64/rust-anything --setenv LANG C.UTF-8 \
  --setenv SCARLETT_PARITY_DISPOSABLE_DB yes --setenv SCARLETT_PARITY_NATIVE_ONLY yes \
  --setenv SCARLETT_PARITY_PG_PORT 54347 --setenv SCARLETT_PARITY_DB scarlett_rust_parity_9001_1 \
  --setenv DATABASE_URL postgres://factory:factory@127.0.0.1:54347/scarlett_rust_parity_9001_1 \
  --setenv PGHOST 127.0.0.1 --setenv PGPORT 54347 --setenv PGUSER factory --setenv PGPASSWORD factory \
  --setenv FACTORY_CREDENTIAL_ENCRYPTION_KEY AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
  --setenv FACTORY_STATE_SECRET scarlett-isolated-replay \
  --setenv MASTRA_TELEMETRY_DISABLED 1 --setenv MASTRA_OFFLINE true \
  /bin/bash /home/lewis/src/isoloated/IntegratorL6-gate2/.verify-l6/netns-run.sh "$@"
