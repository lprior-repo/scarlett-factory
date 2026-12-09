import { join } from "node:path";
import { pathToFileURL } from "node:url";

const factoryDist = process.env.FACTORY_DIST;
if (!factoryDist) {
    throw new Error("FACTORY_DIST must point at the installed @mastra/factory/dist directory");
}

const { isMeaningfulToolName, observeSessionFirstExec } = await import(
    pathToFileURL(join(factoryDist, "session", "first-exec-capture.js")).href,
);

const classificationNames = [
    null,
    "",
    "mastra_workspace_custom",
    "mastra_workspace_",
    "mastra_workspace",
    "mastra_workspaceX_custom",
    "view",
    "write_file",
    "string_replace_lsp",
    "find_files",
    "delete_file",
    "file_stat",
    "mkdir",
    "search_content",
    "ast_smart_edit",
    "lsp_inspect",
    "execute_command",
    "get_process_output",
    "kill_process",
    "memory",
    "notification_inbox",
    "sandbox.executeCommand",
    "other_view",
];

const event = (type, fields = {}) => ({ type, ...fields });
const cases = [
    {
        name: "filters_before_first_workspace_exec",
        sessionId: "session-filtered",
        auditOutcome: "resolve",
        events: [
            event("tool_start", { toolCallId: "memory", toolName: "memory" }),
            event("tool_end", { toolCallId: "memory", isError: false, denied: false }),
            event("tool_start", { toolCallId: "failed", toolName: "view" }),
            event("tool_end", { toolCallId: "failed", isError: true, denied: false }),
            event("tool_start", { toolCallId: "denied", toolName: "execute_command" }),
            event("tool_end", { toolCallId: "denied", isError: false, denied: true }),
            event("tool_start", { toolCallId: "preflight", toolName: "sandbox.executeCommand" }),
            event("tool_end", { toolCallId: "preflight", isError: false, denied: false }),
            event("tool_start", { toolCallId: "cancelled", toolName: "delete_file" }),
            event("tool_suspended", { toolCallId: "cancelled" }),
            event("tool_suspension_cancelled", { toolCallId: "cancelled" }),
            event("tool_end", { toolCallId: "cancelled", isError: false, denied: false }),
            event("tool_start", { toolCallId: "transient", toolName: "find_files" }),
            event("agent_end"),
            event("tool_end", { toolCallId: "transient", isError: false, denied: false }),
            event("tool_start", { toolCallId: "workspace", toolName: "mastra_workspace_custom" }),
            event("tool_suspended", { toolCallId: "workspace" }),
            event("agent_end"),
            event("tool_end", { toolCallId: "workspace", isError: false, denied: false }),
            event("tool_start", { toolCallId: "after", toolName: "view" }),
            event("tool_end", { toolCallId: "after", isError: false, denied: false }),
        ],
    },
    {
        name: "agent_end_retains_only_suspended_calls",
        sessionId: "session-suspended",
        auditOutcome: "resolve",
        events: [
            event("tool_start", { toolCallId: "transient", toolName: "view" }),
            event("agent_end"),
            event("tool_end", { toolCallId: "transient", isError: false, denied: false }),
            event("tool_start", { toolCallId: "parked", toolName: "write_file" }),
            event("tool_suspended", { toolCallId: "parked" }),
            event("agent_end"),
            event("tool_end", { toolCallId: "parked", isError: false, denied: false }),
        ],
    },
    {
        name: "cancelled_suspension_drops_tool_name",
        sessionId: "session-cancelled",
        auditOutcome: "resolve",
        events: [
            event("tool_start", { toolCallId: "cancelled", toolName: "mkdir" }),
            event("tool_suspended", { toolCallId: "cancelled" }),
            event("tool_suspension_cancelled", { toolCallId: "cancelled" }),
            event("tool_end", { toolCallId: "cancelled", isError: false, denied: false }),
        ],
    },
    {
        name: "audit_rejection_warns_after_unsubscribe",
        sessionId: "session-rejected",
        auditOutcome: "reject",
        auditError: "audit rejected",
        events: [
            event("tool_start", { toolCallId: "first", toolName: "mastra_workspace_custom" }),
            event("tool_end", { toolCallId: "first", isError: false, denied: false }),
            event("tool_start", { toolCallId: "second", toolName: "view" }),
            event("tool_end", { toolCallId: "second", isError: false, denied: false }),
        ],
    },
    {
        name: "unsubscribe_error_stops_write_and_duplicate_effect",
        sessionId: "session-unsubscribe-error",
        auditOutcome: "resolve",
        unsubscribeError: "unsubscribe failed",
        events: [
            event("tool_start", { toolCallId: "first", toolName: "view" }),
            event("tool_end", { toolCallId: "first", isError: false, denied: false }),
            event("tool_start", { toolCallId: "second", toolName: "execute_command" }),
            event("tool_end", { toolCallId: "second", isError: false, denied: false }),
        ],
    },
    {
        name: "synchronous_audit_error_follows_unsubscribe",
        sessionId: "session-sync-error",
        auditOutcome: "throw",
        auditError: "audit threw",
        events: [
            event("tool_start", { toolCallId: "first", toolName: "view" }),
            event("tool_end", { toolCallId: "first", isError: false, denied: false }),
            event("tool_start", { toolCallId: "second", toolName: "view" }),
            event("tool_end", { toolCallId: "second", isError: false, denied: false }),
        ],
    },
    {
        name: "subscription_error_propagates",
        sessionId: "session-subscribe-error",
        auditOutcome: "resolve",
        subscribeError: "subscription failed",
        events: [
            event("tool_start", { toolCallId: "first", toolName: "view" }),
            event("tool_end", { toolCallId: "first", isError: false, denied: false }),
        ],
    },
    {
        name: "identity_error_after_unsubscribe",
        sessionId: "session-identity-error",
        auditOutcome: "resolve",
        identityError: "identity failed",
        events: [
            event("tool_start", { toolCallId: "first", toolName: "view" }),
            event("tool_end", { toolCallId: "first", isError: false, denied: false }),
        ],
    },
];

const captureCase = async (input) => {
    const trace = [];
    const warnings = [];
    const listeners = new Set();
    let unsubscribeCalls = 0;
    let returned;
    const session = {
        identity: {
            getId() {
                trace.push({ op: "get_id" });
                if (input.identityError) {
                    throw new Error(input.identityError);
                }
                return input.sessionId;
            },
        },
        subscribe(listener) {
            trace.push({ op: "subscribe" });
            if (input.subscribeError) {
                throw new Error(input.subscribeError);
            }
            listeners.add(listener);
            return () => {
                trace.push({ op: "unsubscribe" });
                unsubscribeCalls += 1;
                if (input.unsubscribeError && unsubscribeCalls === 1) {
                    throw new Error(input.unsubscribeError);
                }
                listeners.delete(listener);
            };
        },
    };
    const sourceControl = {
        sessions: {
            markFirstMeaningfulExec({ sessionId }) {
                trace.push({ op: "audit_write", sessionId });
                if (input.auditOutcome === "throw") {
                    throw new Error(input.auditError);
                }
                if (input.auditOutcome === "reject") {
                    return Promise.reject(new Error(input.auditError));
                }
                return Promise.resolve();
            },
        },
    };
    const originalWarn = console.warn;
    console.warn = (message, error) => {
        const warning = { message, error: error instanceof Error ? error.message : String(error) };
        warnings.push(warning);
        trace.push({ op: "warn", ...warning });
    };

    try {
        try {
            returned = observeSessionFirstExec(session, { sourceControl });
        } catch (error) {
            trace.push({ op: "registration_error", message: error.message });
        }
        for (const currentEvent of input.events) {
            trace.push({ op: "emit", type: currentEvent.type });
            for (const listener of [...listeners]) {
                try {
                    listener(currentEvent);
                } catch (error) {
                    trace.push({ op: "callback_error", message: error.message });
                }
            }
            await Promise.resolve();
        }
        if (typeof returned === "function") {
            try {
                returned();
            } catch (error) {
                trace.push({ op: "teardown_error", message: error.message });
            }
        }
        await Promise.resolve();
    } finally {
        console.warn = originalWarn;
    }

    return {
        ...input,
        hasUnsubscribe: typeof returned === "function",
        trace,
        warnings,
        activeListeners: listeners.size,
    };
};

const captured = [];
for (const input of cases) {
    captured.push(await captureCase(input));
}
const output = {
    source: "session/first-exec-capture.js",
    classification: classificationNames.map((name) => ({
        name,
        meaningful: isMeaningfulToolName(name),
    })),
    cases: captured,
};
process.stdout.write(`${JSON.stringify(output, null, 2)}\n`);
