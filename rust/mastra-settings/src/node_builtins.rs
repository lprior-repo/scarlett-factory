//! Node 24.14.0 `lib/` sources the plugin runtime runs for `node:*` built-ins. Each file is the
//! byte-identical upstream file (`node-lib/` mirrors `lib/`); the loader in `plugin_node_loader.js`
//! supplies the wrapper, primordials, and `internalBinding`, so nothing here is edited.

/// Source of the Node-internal module `id` (e.g. `events`, `internal/util`), if vendored.
pub fn source(id: &str) -> Option<&'static str> {
    Some(match id {
        "events" => include_str!("../node-lib/events.js"),
        "internal/assert" => include_str!("../node-lib/internal/assert.js"),
        "internal/errors" => include_str!("../node-lib/internal/errors.js"),
        "internal/events/abort_listener" => {
            include_str!("../node-lib/internal/events/abort_listener.js")
        }
        "internal/options" => include_str!("../node-lib/internal/options.js"),
        "internal/per_context/primordials" => {
            include_str!("../node-lib/internal/per_context/primordials.js")
        }
        "internal/util" => include_str!("../node-lib/internal/util.js"),
        "internal/util/inspect" => include_str!("../node-lib/internal/util/inspect.js"),
        "internal/util/types" => include_str!("../node-lib/internal/util/types.js"),
        "internal/validators" => include_str!("../node-lib/internal/validators.js"),
        _ => return None,
    })
}
