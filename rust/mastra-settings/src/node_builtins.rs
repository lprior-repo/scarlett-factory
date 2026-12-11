pub fn source(id: &str) -> Option<&'static str> {
    Some(match id {
        "_http_common" => include_str!("../node-lib/_http_common.js"),
        "_http_incoming" => include_str!("../node-lib/_http_incoming.js"),
        "assert" => include_str!("../node-lib/assert.js"),
        "async_hooks" => include_str!("../node-lib/async_hooks.js"),
        "buffer" => include_str!("../node-lib/buffer.js"),
        "child_process" => include_str!("../node-lib/child_process.js"),
        "cluster" => include_str!("../node-lib/cluster.js"),
        "console" => include_str!("../node-lib/console.js"),
        "crypto" => include_str!("../node-lib/crypto.js"),
        "dgram" => include_str!("../node-lib/dgram.js"),
        "diagnostics_channel" => include_str!("../node-lib/diagnostics_channel.js"),
        "dns" => include_str!("../node-lib/dns.js"),
        "events" => include_str!("../node-lib/events.js"),
        "fs" => include_str!("../node-lib/fs.js"),
        "fs/promises" => include_str!("../node-lib/fs/promises.js"),
        "inspector" => include_str!("../node-lib/inspector.js"),
        "internal/abort_controller" => include_str!("../node-lib/internal/abort_controller.js"),
        "internal/assert" => include_str!("../node-lib/internal/assert.js"),
        "internal/assert/assertion_error" => {
            include_str!("../node-lib/internal/assert/assertion_error.js")
        }
        "internal/assert/calltracker" => include_str!("../node-lib/internal/assert/calltracker.js"),
        "internal/assert/myers_diff" => include_str!("../node-lib/internal/assert/myers_diff.js"),
        "internal/assert/utils" => include_str!("../node-lib/internal/assert/utils.js"),
        "internal/async_context_frame" => {
            include_str!("../node-lib/internal/async_context_frame.js")
        }
        "internal/async_hooks" => include_str!("../node-lib/internal/async_hooks.js"),
        "internal/async_local_storage/async_context_frame" => {
            include_str!("../node-lib/internal/async_local_storage/async_context_frame.js")
        }
        "internal/async_local_storage/async_hooks" => {
            include_str!("../node-lib/internal/async_local_storage/async_hooks.js")
        }
        "internal/blob" => include_str!("../node-lib/internal/blob.js"),
        "internal/blocklist" => include_str!("../node-lib/internal/blocklist.js"),
        "internal/bootstrap/realm" => include_str!("../node-lib/internal/bootstrap/realm.js"),
        "internal/buffer" => include_str!("../node-lib/internal/buffer.js"),
        "internal/child_process" => include_str!("../node-lib/internal/child_process.js"),
        "internal/child_process/serialization" => {
            include_str!("../node-lib/internal/child_process/serialization.js")
        }
        "internal/cli_table" => include_str!("../node-lib/internal/cli_table.js"),
        "internal/console/constructor" => {
            include_str!("../node-lib/internal/console/constructor.js")
        }
        "internal/console/global" => include_str!("../node-lib/internal/console/global.js"),
        "internal/constants" => include_str!("../node-lib/internal/constants.js"),
        "internal/crypto/aes" => include_str!("../node-lib/internal/crypto/aes.js"),
        "internal/crypto/argon2" => include_str!("../node-lib/internal/crypto/argon2.js"),
        "internal/crypto/certificate" => include_str!("../node-lib/internal/crypto/certificate.js"),
        "internal/crypto/cfrg" => include_str!("../node-lib/internal/crypto/cfrg.js"),
        "internal/crypto/chacha20_poly1305" => {
            include_str!("../node-lib/internal/crypto/chacha20_poly1305.js")
        }
        "internal/crypto/cipher" => include_str!("../node-lib/internal/crypto/cipher.js"),
        "internal/crypto/diffiehellman" => {
            include_str!("../node-lib/internal/crypto/diffiehellman.js")
        }
        "internal/crypto/ec" => include_str!("../node-lib/internal/crypto/ec.js"),
        "internal/crypto/hash" => include_str!("../node-lib/internal/crypto/hash.js"),
        "internal/crypto/hashnames" => include_str!("../node-lib/internal/crypto/hashnames.js"),
        "internal/crypto/hkdf" => include_str!("../node-lib/internal/crypto/hkdf.js"),
        "internal/crypto/kem" => include_str!("../node-lib/internal/crypto/kem.js"),
        "internal/crypto/keygen" => include_str!("../node-lib/internal/crypto/keygen.js"),
        "internal/crypto/keys" => include_str!("../node-lib/internal/crypto/keys.js"),
        "internal/crypto/mac" => include_str!("../node-lib/internal/crypto/mac.js"),
        "internal/crypto/ml_dsa" => include_str!("../node-lib/internal/crypto/ml_dsa.js"),
        "internal/crypto/ml_kem" => include_str!("../node-lib/internal/crypto/ml_kem.js"),
        "internal/crypto/pbkdf2" => include_str!("../node-lib/internal/crypto/pbkdf2.js"),
        "internal/crypto/random" => include_str!("../node-lib/internal/crypto/random.js"),
        "internal/crypto/rsa" => include_str!("../node-lib/internal/crypto/rsa.js"),
        "internal/crypto/scrypt" => include_str!("../node-lib/internal/crypto/scrypt.js"),
        "internal/crypto/sig" => include_str!("../node-lib/internal/crypto/sig.js"),
        "internal/crypto/util" => include_str!("../node-lib/internal/crypto/util.js"),
        "internal/crypto/webcrypto" => include_str!("../node-lib/internal/crypto/webcrypto.js"),
        "internal/crypto/webidl" => include_str!("../node-lib/internal/crypto/webidl.js"),
        "internal/crypto/x509" => include_str!("../node-lib/internal/crypto/x509.js"),
        "internal/data_url" => include_str!("../node-lib/internal/data_url.js"),
        "internal/deps/acorn/acorn/dist/acorn" => {
            include_str!("../node-lib/internal/deps/acorn/acorn/dist/acorn.js")
        }
        "internal/deps/amaro/dist/index" => {
            include_str!("../node-lib/internal/deps/amaro/dist/index.js")
        }
        "internal/deps/minimatch/index" => {
            include_str!("../node-lib/internal/deps/minimatch/index.js")
        }
        "internal/deps/undici/undici" => include_str!("../node-lib/internal/deps/undici/undici.js"),
        "internal/dgram" => include_str!("../node-lib/internal/dgram.js"),
        "internal/dns/callback_resolver" => {
            include_str!("../node-lib/internal/dns/callback_resolver.js")
        }
        "internal/dns/promises" => include_str!("../node-lib/internal/dns/promises.js"),
        "internal/dns/utils" => include_str!("../node-lib/internal/dns/utils.js"),
        "internal/encoding" => include_str!("../node-lib/internal/encoding.js"),
        "internal/encoding/single-byte" => {
            include_str!("../node-lib/internal/encoding/single-byte.js")
        }
        "internal/encoding/util" => include_str!("../node-lib/internal/encoding/util.js"),
        "internal/error_serdes" => include_str!("../node-lib/internal/error_serdes.js"),
        "internal/errors" => include_str!("../node-lib/internal/errors.js"),
        "internal/errors/error_source" => {
            include_str!("../node-lib/internal/errors/error_source.js")
        }
        "internal/event_target" => include_str!("../node-lib/internal/event_target.js"),
        "internal/events/abort_listener" => {
            include_str!("../node-lib/internal/events/abort_listener.js")
        }
        "internal/events/symbols" => include_str!("../node-lib/internal/events/symbols.js"),
        "internal/fixed_queue" => include_str!("../node-lib/internal/fixed_queue.js"),
        "internal/freelist" => include_str!("../node-lib/internal/freelist.js"),
        "internal/freeze_intrinsics" => include_str!("../node-lib/internal/freeze_intrinsics.js"),
        "internal/fs/cp/cp" => include_str!("../node-lib/internal/fs/cp/cp.js"),
        "internal/fs/cp/cp-sync" => include_str!("../node-lib/internal/fs/cp/cp-sync.js"),
        "internal/fs/dir" => include_str!("../node-lib/internal/fs/dir.js"),
        "internal/fs/glob" => include_str!("../node-lib/internal/fs/glob.js"),
        "internal/fs/promises" => include_str!("../node-lib/internal/fs/promises.js"),
        "internal/fs/read/context" => include_str!("../node-lib/internal/fs/read/context.js"),
        "internal/fs/recursive_watch" => include_str!("../node-lib/internal/fs/recursive_watch.js"),
        "internal/fs/rimraf" => include_str!("../node-lib/internal/fs/rimraf.js"),
        "internal/fs/streams" => include_str!("../node-lib/internal/fs/streams.js"),
        "internal/fs/utils" => include_str!("../node-lib/internal/fs/utils.js"),
        "internal/fs/watchers" => include_str!("../node-lib/internal/fs/watchers.js"),
        "internal/heap_utils" => include_str!("../node-lib/internal/heap_utils.js"),
        "internal/inspector/network" => include_str!("../node-lib/internal/inspector/network.js"),
        "internal/inspector/network_http" => {
            include_str!("../node-lib/internal/inspector/network_http.js")
        }
        "internal/inspector/network_http2" => {
            include_str!("../node-lib/internal/inspector/network_http2.js")
        }
        "internal/inspector/network_resources" => {
            include_str!("../node-lib/internal/inspector/network_resources.js")
        }
        "internal/inspector/network_undici" => {
            include_str!("../node-lib/internal/inspector/network_undici.js")
        }
        "internal/inspector_async_hook" => {
            include_str!("../node-lib/internal/inspector_async_hook.js")
        }
        "internal/inspector_network_tracking" => {
            include_str!("../node-lib/internal/inspector_network_tracking.js")
        }
        "internal/js_stream_socket" => include_str!("../node-lib/internal/js_stream_socket.js"),
        "internal/linkedlist" => include_str!("../node-lib/internal/linkedlist.js"),
        "internal/locks" => include_str!("../node-lib/internal/locks.js"),
        "internal/mime" => include_str!("../node-lib/internal/mime.js"),
        "internal/modules/cjs/loader" => include_str!("../node-lib/internal/modules/cjs/loader.js"),
        "internal/modules/customization_hooks" => {
            include_str!("../node-lib/internal/modules/customization_hooks.js")
        }
        "internal/modules/esm/assert" => include_str!("../node-lib/internal/modules/esm/assert.js"),
        "internal/modules/esm/create_dynamic_module" => {
            include_str!("../node-lib/internal/modules/esm/create_dynamic_module.js")
        }
        "internal/modules/esm/formats" => {
            include_str!("../node-lib/internal/modules/esm/formats.js")
        }
        "internal/modules/esm/get_format" => {
            include_str!("../node-lib/internal/modules/esm/get_format.js")
        }
        "internal/modules/esm/hooks" => include_str!("../node-lib/internal/modules/esm/hooks.js"),
        "internal/modules/esm/initialize_import_meta" => {
            include_str!("../node-lib/internal/modules/esm/initialize_import_meta.js")
        }
        "internal/modules/esm/load" => include_str!("../node-lib/internal/modules/esm/load.js"),
        "internal/modules/esm/loader" => include_str!("../node-lib/internal/modules/esm/loader.js"),
        "internal/modules/esm/module_job" => {
            include_str!("../node-lib/internal/modules/esm/module_job.js")
        }
        "internal/modules/esm/module_map" => {
            include_str!("../node-lib/internal/modules/esm/module_map.js")
        }
        "internal/modules/esm/resolve" => {
            include_str!("../node-lib/internal/modules/esm/resolve.js")
        }
        "internal/modules/esm/shared_constants" => {
            include_str!("../node-lib/internal/modules/esm/shared_constants.js")
        }
        "internal/modules/esm/translators" => {
            include_str!("../node-lib/internal/modules/esm/translators.js")
        }
        "internal/modules/esm/utils" => include_str!("../node-lib/internal/modules/esm/utils.js"),
        "internal/modules/helpers" => include_str!("../node-lib/internal/modules/helpers.js"),
        "internal/modules/package_json_reader" => {
            include_str!("../node-lib/internal/modules/package_json_reader.js")
        }
        "internal/modules/run_main" => include_str!("../node-lib/internal/modules/run_main.js"),
        "internal/modules/typescript" => include_str!("../node-lib/internal/modules/typescript.js"),
        "internal/net" => include_str!("../node-lib/internal/net.js"),
        "internal/options" => include_str!("../node-lib/internal/options.js"),
        "internal/per_context/primordials" => {
            include_str!("../node-lib/internal/per_context/primordials.js")
        }
        "internal/perf/event_loop_utilization" => {
            include_str!("../node-lib/internal/perf/event_loop_utilization.js")
        }
        "internal/perf/observe" => include_str!("../node-lib/internal/perf/observe.js"),
        "internal/perf/performance_entry" => {
            include_str!("../node-lib/internal/perf/performance_entry.js")
        }
        "internal/perf/utils" => include_str!("../node-lib/internal/perf/utils.js"),
        "internal/priority_queue" => include_str!("../node-lib/internal/priority_queue.js"),
        "internal/process/execution" => include_str!("../node-lib/internal/process/execution.js"),
        "internal/process/per_thread" => include_str!("../node-lib/internal/process/per_thread.js"),
        "internal/process/permission" => include_str!("../node-lib/internal/process/permission.js"),
        "internal/process/pre_execution" => {
            include_str!("../node-lib/internal/process/pre_execution.js")
        }
        "internal/process/promises" => include_str!("../node-lib/internal/process/promises.js"),
        "internal/process/report" => include_str!("../node-lib/internal/process/report.js"),
        "internal/process/task_queues" => {
            include_str!("../node-lib/internal/process/task_queues.js")
        }
        "internal/process/warning" => include_str!("../node-lib/internal/process/warning.js"),
        "internal/promise_hooks" => include_str!("../node-lib/internal/promise_hooks.js"),
        "internal/querystring" => include_str!("../node-lib/internal/querystring.js"),
        "internal/readline/callbacks" => include_str!("../node-lib/internal/readline/callbacks.js"),
        "internal/readline/emitKeypressEvents" => {
            include_str!("../node-lib/internal/readline/emitKeypressEvents.js")
        }
        "internal/readline/interface" => include_str!("../node-lib/internal/readline/interface.js"),
        "internal/readline/utils" => include_str!("../node-lib/internal/readline/utils.js"),
        "internal/repl/history" => include_str!("../node-lib/internal/repl/history.js"),
        "internal/socket_list" => include_str!("../node-lib/internal/socket_list.js"),
        "internal/socketaddress" => include_str!("../node-lib/internal/socketaddress.js"),
        "internal/source_map/prepare_stack_trace" => {
            include_str!("../node-lib/internal/source_map/prepare_stack_trace.js")
        }
        "internal/source_map/source_map" => {
            include_str!("../node-lib/internal/source_map/source_map.js")
        }
        "internal/source_map/source_map_cache" => {
            include_str!("../node-lib/internal/source_map/source_map_cache.js")
        }
        "internal/source_map/source_map_cache_map" => {
            include_str!("../node-lib/internal/source_map/source_map_cache_map.js")
        }
        "internal/stream_base_commons" => {
            include_str!("../node-lib/internal/stream_base_commons.js")
        }
        "internal/streams/add-abort-signal" => {
            include_str!("../node-lib/internal/streams/add-abort-signal.js")
        }
        "internal/streams/compose" => include_str!("../node-lib/internal/streams/compose.js"),
        "internal/streams/destroy" => include_str!("../node-lib/internal/streams/destroy.js"),
        "internal/streams/duplex" => include_str!("../node-lib/internal/streams/duplex.js"),
        "internal/streams/duplexify" => include_str!("../node-lib/internal/streams/duplexify.js"),
        "internal/streams/duplexpair" => include_str!("../node-lib/internal/streams/duplexpair.js"),
        "internal/streams/end-of-stream" => {
            include_str!("../node-lib/internal/streams/end-of-stream.js")
        }
        "internal/streams/fast-utf8-stream" => {
            include_str!("../node-lib/internal/streams/fast-utf8-stream.js")
        }
        "internal/streams/from" => include_str!("../node-lib/internal/streams/from.js"),
        "internal/streams/lazy_transform" => {
            include_str!("../node-lib/internal/streams/lazy_transform.js")
        }
        "internal/streams/legacy" => include_str!("../node-lib/internal/streams/legacy.js"),
        "internal/streams/operators" => include_str!("../node-lib/internal/streams/operators.js"),
        "internal/streams/passthrough" => {
            include_str!("../node-lib/internal/streams/passthrough.js")
        }
        "internal/streams/pipeline" => include_str!("../node-lib/internal/streams/pipeline.js"),
        "internal/streams/readable" => include_str!("../node-lib/internal/streams/readable.js"),
        "internal/streams/state" => include_str!("../node-lib/internal/streams/state.js"),
        "internal/streams/transform" => include_str!("../node-lib/internal/streams/transform.js"),
        "internal/streams/utils" => include_str!("../node-lib/internal/streams/utils.js"),
        "internal/streams/writable" => include_str!("../node-lib/internal/streams/writable.js"),
        "internal/test/binding" => include_str!("../node-lib/internal/test/binding.js"),
        "internal/timers" => include_str!("../node-lib/internal/timers.js"),
        "internal/tls/common" => include_str!("../node-lib/internal/tls/common.js"),
        "internal/tls/secure-context" => include_str!("../node-lib/internal/tls/secure-context.js"),
        "internal/tls/wrap" => include_str!("../node-lib/internal/tls/wrap.js"),
        "internal/trace_events_async_hooks" => {
            include_str!("../node-lib/internal/trace_events_async_hooks.js")
        }
        "internal/tty" => include_str!("../node-lib/internal/tty.js"),
        "internal/url" => include_str!("../node-lib/internal/url.js"),
        "internal/util" => include_str!("../node-lib/internal/util.js"),
        "internal/util/colors" => include_str!("../node-lib/internal/util/colors.js"),
        "internal/util/comparisons" => include_str!("../node-lib/internal/util/comparisons.js"),
        "internal/util/debuglog" => include_str!("../node-lib/internal/util/debuglog.js"),
        "internal/util/inspect" => include_str!("../node-lib/internal/util/inspect.js"),
        "internal/util/trace_sigint" => include_str!("../node-lib/internal/util/trace_sigint.js"),
        "internal/util/types" => include_str!("../node-lib/internal/util/types.js"),
        "internal/v8/startup_snapshot" => {
            include_str!("../node-lib/internal/v8/startup_snapshot.js")
        }
        "internal/validators" => include_str!("../node-lib/internal/validators.js"),
        "internal/vm" => include_str!("../node-lib/internal/vm.js"),
        "internal/vm/module" => include_str!("../node-lib/internal/vm/module.js"),
        "internal/watchdog" => include_str!("../node-lib/internal/watchdog.js"),
        "internal/webidl" => include_str!("../node-lib/internal/webidl.js"),
        "internal/webstreams/adapters" => {
            include_str!("../node-lib/internal/webstreams/adapters.js")
        }
        "internal/webstreams/queuingstrategies" => {
            include_str!("../node-lib/internal/webstreams/queuingstrategies.js")
        }
        "internal/webstreams/readablestream" => {
            include_str!("../node-lib/internal/webstreams/readablestream.js")
        }
        "internal/webstreams/transfer" => {
            include_str!("../node-lib/internal/webstreams/transfer.js")
        }
        "internal/webstreams/util" => include_str!("../node-lib/internal/webstreams/util.js"),
        "internal/webstreams/writablestream" => {
            include_str!("../node-lib/internal/webstreams/writablestream.js")
        }
        "internal/worker" => include_str!("../node-lib/internal/worker.js"),
        "internal/worker/io" => include_str!("../node-lib/internal/worker/io.js"),
        "internal/worker/js_transferable" => {
            include_str!("../node-lib/internal/worker/js_transferable.js")
        }
        "internal/worker/messaging" => include_str!("../node-lib/internal/worker/messaging.js"),
        "module" => include_str!("../node-lib/module.js"),
        "net" => include_str!("../node-lib/net.js"),
        "os" => include_str!("../node-lib/os.js"),
        "path" => include_str!("../node-lib/path.js"),
        "querystring" => include_str!("../node-lib/querystring.js"),
        "stream" => include_str!("../node-lib/stream.js"),
        "stream/promises" => include_str!("../node-lib/stream/promises.js"),
        "string_decoder" => include_str!("../node-lib/string_decoder.js"),
        "timers" => include_str!("../node-lib/timers.js"),
        "timers/promises" => include_str!("../node-lib/timers/promises.js"),
        "tls" => include_str!("../node-lib/tls.js"),
        "util" => include_str!("../node-lib/util.js"),
        "util/types" => include_str!("../node-lib/util/types.js"),
        "v8" => include_str!("../node-lib/v8.js"),
        "vm" => include_str!("../node-lib/vm.js"),
        "worker_threads" => include_str!("../node-lib/worker_threads.js"),
        _ => return None,
    })
}
