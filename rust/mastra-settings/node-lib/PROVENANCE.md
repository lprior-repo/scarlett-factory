# Vendored Node.js builtin sources

- Upstream: Node.js v24.14.0, https://github.com/nodejs/node/tree/v24.14.0/lib
- Copied from the embedded builtin sources of `node v24.14.0` (`process.binding('natives')`), unmodified.
- Verified byte-identical against that binary; re-check with the same `process.binding('natives')` comparison.
- License: `LICENSE` in this directory (Node.js and Joyent terms, excerpted from upstream `LICENSE` at v24.14.0).
- Adaptations live only in `../src/plugin_node_loader.js` (loader shim and bindings), never in these files.
