# Build utilities

Build utilities for this derived specification bundle. All paths are
bundle-relative; run them from this directory or set the documented
environment variables. Historical source inputs not included in the bundle
must be supplied explicitly using environment variables; no tool assumes the
original author's filesystem layout. The HTTP source artifacts are preserved
as classification.yaml, corrections.yaml, controls.yaml, families.yaml and
ops_table.yaml; use these YAML files instead of the historical JSON paths.
Order when source inputs are available: build_v4_catalog.py, build_v4_tla.py,
cateq.py, build_table.py, gen_http_tla.py, export_contract.py, build_master.py.
These tools are generators, not verification evidence. Run `finalize.py` only
after reproducing all model evidence, including the HTTP negative controls,
and regenerate complete bundle-relative `SHA256SUMS` after any subsequent
file changes.

To record current HTTP fault-control evidence, run
`TLA2TOOLS=/path/to/tla2tools.jar python3 http/run_controls.py /external/fresh-control-run`
from the bundle root. The runner loads controls.yaml and families.yaml. Each
control gets an isolated directory containing the exact generated config, TLC
log and a digest-bound receipt. Keep this output outside the bundle; pass it
to `validate_v4.py <bundle_dir> <repo_dir> --http-control-evidence /external/fresh-control-run`.
Existing `checks/http/controls/` logs remain historical and are not rewritten
or promoted to current evidence. After changing any bundle or generation
source, regenerate `SHA256SUMS` from the complete final bundle before release.

## Python dependencies

`validate_v4.py` and the control runner require Python 3.10+ plus:

- jsonschema
- PyYAML

Install with:

    pip install jsonschema pyyaml
