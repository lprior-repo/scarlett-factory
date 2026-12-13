let calls = [];
let lockMap = {};

function serializeTriageComment(key, operation) {
    const previous = lockMap[key] ?? Promise.resolve();
    let release;
    const current = new Promise((resolve) => {
        release = resolve;
    });
    const queued = previous.then(() => current);
    lockMap[key] = queued;
    return previous.then(() => {
        return operation().finally(() => {
            release();
            if (lockMap[key] === queued) delete lockMap[key];
        });
    });
}

function factorySessionUrl(params) {
    return `https://factory.example.com/${params.factoryProjectId}/sessions/${params.sessionId}/${params.threadId ?? ''}`;
}

function withSessionFooter(body, url) {
    return body + "\n\n<!-- mastra-factory-session -->\n[Factory session](" + url + ")";
}

async function upsertFactoryTriageComment(requestContext, input, github) {
    const target = requestContext;
    const own = target.own;
    if (!own) throw new Error("The triage handoff needs a session filed under a single repository.");
    const installation = await github.getInstallation(target.orgId, own.connection.installationId);
    if (!installation) throw new Error("Source-control installation not found for this organization.");
    const installationId = Number(installation.externalId);
    if (!Number.isSafeInteger(installationId) || installationId <= 0) throw new Error("GitHub installation is invalid.");
    return serializeTriageComment(`${installationId}:${own.repository.externalId}:${input.issueNumber}`, () => github.upsertFactoryTriageComment({
        installationId,
        repository: own.repository.slug,
        issueNumber: input.issueNumber,
        body: withSessionFooter(input.body, factorySessionUrl({
            factoryProjectId: target.factoryProjectId,
            sessionId: target.context.sessionId,
            threadId: target.threadId
        }))
    }));
}

async function runTests() {
    calls = [];
    const github = {
        getInstallation: async (orgId, installationId) => {
            return { externalId: "789" };
        },
        upsertFactoryTriageComment: async (params) => {
            calls.push(params);
            return { ok: true };
        }
    };

    const requestContext = {
        orgId: "org-1",
        factoryProjectId: "proj-1",
        threadId: "thread-1",
        context: { sessionId: "session-1" },
        own: {
            connection: { installationId: "456" },
            repository: { externalId: "ext-123", slug: "owner/repo" }
        }
    };

    try {
        await upsertFactoryTriageComment(requestContext, { issueNumber: 42, body: "<!-- mastra-factory-triage -->\nSome triage body" }, github);
        console.log("happy-path:ok");
        console.log("call-1:" + JSON.stringify(calls[0]));
    } catch (e) {
        console.log("happy-path:err:" + e.message);
    }

    calls = [];
    lockMap = {};
    const requestContextNoOwn = { ...requestContext, own: null };
    try {
        await upsertFactoryTriageComment(requestContextNoOwn, { issueNumber: 43, body: "<!-- mastra-factory-triage -->\nBody" }, github);
        console.log("missing-own-repo:ok");
    } catch (e) {
        console.log("missing-own-repo:err:" + e.message);
    }

    calls = [];
    lockMap = {};
    const githubNoInstall = {
        getInstallation: async () => null,
        upsertFactoryTriageComment: async () => ({ ok: true })
    };
    try {
        await upsertFactoryTriageComment(requestContext, { issueNumber: 44, body: "<!-- mastra-factory-triage -->\nBody" }, githubNoInstall);
        console.log("installation-not-found:ok");
    } catch (e) {
        console.log("installation-not-found:err:" + e.message);
    }

    calls = [];
    lockMap = {};
    const githubBadInstall = {
        getInstallation: async () => ({ externalId: "not-a-number" }),
        upsertFactoryTriageComment: async () => ({ ok: true })
    };
    try {
        await upsertFactoryTriageComment(requestContext, { issueNumber: 45, body: "<!-- mastra-factory-triage -->\nBody" }, githubBadInstall);
        console.log("invalid-installation-id:ok");
    } catch (e) {
        console.log("invalid-installation-id:err:" + e.message);
    }

    calls = [];
    lockMap = {};
    const githubWhitespace = {
        getInstallation: async () => ({ externalId: "  789  " }),
        upsertFactoryTriageComment: async (params) => {
            calls.push(params);
            return { ok: true };
        }
    };
    try {
        await upsertFactoryTriageComment(requestContext, { issueNumber: 46, body: "<!-- mastra-factory-triage -->\nBody" }, githubWhitespace);
        console.log("whitespace-installation-id:ok");
        console.log("whitespace-installation-id:" + calls[0].installationId);
    } catch (e) {
        console.log("whitespace-installation-id:err:" + e.message);
    }

    calls = [];
    lockMap = {};
    const githubHex = {
        getInstallation: async () => ({ externalId: "0x1E5" }),
        upsertFactoryTriageComment: async (params) => {
            calls.push(params);
            return { ok: true };
        }
    };
    try {
        await upsertFactoryTriageComment(requestContext, { issueNumber: 47, body: "<!-- mastra-factory-triage -->\nBody" }, githubHex);
        console.log("hex-installation-id:ok");
        console.log("hex-installation-id:" + calls[0].installationId);
    } catch (e) {
        console.log("hex-installation-id:err:" + e.message);
    }

    calls = [];
    lockMap = {};
    const githubBinary = {
        getInstallation: async () => ({ externalId: "0b10" }),
        upsertFactoryTriageComment: async (params) => {
            calls.push(params);
            return { ok: true };
        }
    };
    try {
        await upsertFactoryTriageComment(requestContext, { issueNumber: 48, body: "<!-- mastra-factory-triage -->\nBody" }, githubBinary);
        console.log("binary-installation-id:ok");
        console.log("binary-installation-id:" + calls[0].installationId);
    } catch (e) {
        console.log("binary-installation-id:err:" + e.message);
    }

    calls = [];
    lockMap = {};
    const githubOctal = {
        getInstallation: async () => ({ externalId: "0o10" }),
        upsertFactoryTriageComment: async (params) => {
            calls.push(params);
            return { ok: true };
        }
    };
    try {
        await upsertFactoryTriageComment(requestContext, { issueNumber: 49, body: "<!-- mastra-factory-triage -->\nBody" }, githubOctal);
        console.log("octal-installation-id:ok");
        console.log("octal-installation-id:" + calls[0].installationId);
    } catch (e) {
        console.log("octal-installation-id:err:" + e.message);
    }

    calls = [];
    lockMap = {};
    const githubSigned = {
        getInstallation: async () => ({ externalId: "+789" }),
        upsertFactoryTriageComment: async (params) => {
            calls.push(params);
            return { ok: true };
        }
    };
    try {
        await upsertFactoryTriageComment(requestContext, { issueNumber: 50, body: "<!-- mastra-factory-triage -->\nBody" }, githubSigned);
        console.log("signed-installation-id:ok");
        console.log("signed-installation-id:" + calls[0].installationId);
    } catch (e) {
        console.log("signed-installation-id:err:" + e.message);
    }

    calls = [];
    lockMap = {};
    const githubBom = {
        getInstallation: async () => ({ externalId: "\u{feff}789\u{feff}" }),
        upsertFactoryTriageComment: async (params) => {
            calls.push(params);
            return { ok: true };
        }
    };
    try {
        await upsertFactoryTriageComment(requestContext, { issueNumber: 51, body: "<!-- mastra-factory-triage -->\nBody" }, githubBom);
        console.log("bom-whitespace-installation-id:ok");
        console.log("bom-whitespace-installation-id:" + calls[0].installationId);
    } catch (e) {
        console.log("bom-whitespace-installation-id:err:" + e.message);
    }

    console.log("lock-map-size:" + Object.keys(lockMap).length);
}

runTests();