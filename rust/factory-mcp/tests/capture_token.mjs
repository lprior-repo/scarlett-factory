import { registerHooks } from "node:module";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

const factoryDist = process.env.FACTORY_DIST ?? resolve(import.meta.dirname, "../../../node_modules/@mastra/factory/dist");
const resource = "https://factory.example.test/mcp";
const issuer = "https://issuer.example.test/tenant///";

function scenario(name, overrides = {}) {
  return {
    name,
    input: {
      token: `token:${name}`,
      authorizationServers: [issuer],
      resource,
      decodedClaims: {
        iss: issuer,
        sub: "untrusted-subject",
        org_id: "untrusted-org",
        aud: "untrusted-audience",
      },
      decodeError: null,
      verifiedClaims: { aud: resource, sub: "verified-user", org_id: null },
      verificationFailure: null,
      callerEnabled: false,
      callerResult: null,
      callerError: null,
      ...overrides,
    },
    calls: [],
    keyIssuer: null,
  };
}

const scenarios = [
  scenario("caller_recheck_replaces_verified_claims", {
    verifiedClaims: { aud: resource, sub: "verified-user", org_id: "verified-org" },
    callerEnabled: true,
    callerResult: {
      userId: "rechecked-user",
      orgId: "rechecked-org",
      profile: { name: "Rechecked User", email: "user@example.test", avatarUrl: "https://example.test/user.png" },
    },
  }),
  scenario("verified_claims_without_org_skip_caller", {
    verifiedClaims: { aud: resource, sub: "verified-user", org_id: "" },
    callerEnabled: true,
  }),
  scenario("verified_org_without_caller_resolver", {
    verifiedClaims: { aud: resource, sub: "verified-user", org_id: "verified-org" },
  }),
  scenario("malformed_token_skips_verification", {
    decodeError: "malformed token",
  }),
  scenario("non_string_issuer_skips_verification", {
    decodedClaims: { iss: 17, sub: "untrusted-subject" },
  }),
  scenario("disallowed_issuer_skips_verification", {
    decodedClaims: { iss: "https://attacker.example.test" },
  }),
  scenario("mixed_audiences_are_rejected_after_verification", {
    verifiedClaims: {
      aud: [resource, "https://another.example.test/mcp"],
      sub: "verified-user",
      org_id: null,
    },
  }),
  scenario("empty_subject_is_rejected", {
    verifiedClaims: { aud: resource, sub: "", org_id: null },
  }),
  scenario("missing_subject_is_rejected", {
    verifiedClaims: { aud: resource, org_id: null },
  }),
  scenario("invalid_jose_becomes_no_caller", {
    verificationFailure: {
      className: "JOSEError",
      name: "JOSEError",
      message: "invalid signature",
      code: "ERR_JWS_SIGNATURE_VERIFICATION_FAILED",
    },
  }),
  scenario("jwks_timeout_propagates", {
    verificationFailure: {
      className: "JWKSTimeout",
      name: "JWKSTimeout",
      message: "key retrieval timed out",
      code: "ERR_JWKS_TIMEOUT",
    },
  }),
  scenario("jwks_invalid_propagates", {
    verificationFailure: {
      className: "JWKSInvalid",
      name: "JWKSInvalid",
      message: "key set invalid",
      code: "ERR_JWKS_INVALID",
    },
  }),
  scenario("generic_jose_error_propagates", {
    verificationFailure: {
      className: "JOSEError",
      name: "JOSEError",
      message: "generic JOSE failure",
      code: "ERR_JOSE_GENERIC",
    },
  }),
  scenario("caller_not_found_rejects_token", {
    verifiedClaims: { aud: resource, sub: "verified-user", org_id: "verified-org" },
    callerEnabled: true,
    callerResult: null,
  }),
  scenario("caller_error_propagates", {
    verifiedClaims: { aud: resource, sub: "verified-user", org_id: "verified-org" },
    callerEnabled: true,
    callerError: {
      className: "Error",
      name: "Error",
      message: "caller service unavailable",
      code: null,
    },
  }),
];

const byToken = new Map(scenarios.map((entry) => [entry.input.token, entry]));
globalThis.__mcpTokenOracle = { byToken, current: null };

const joseShim = `
class JOSEError extends Error {
  constructor(message, code) {
    super(message);
    this.name = "JOSEError";
    this.code = code;
  }
}
class JWKSTimeout extends JOSEError {
  constructor(message) {
    super(message, "ERR_JWKS_TIMEOUT");
    this.name = "JWKSTimeout";
  }
}
class JWKSInvalid extends JOSEError {
  constructor(message) {
    super(message, "ERR_JWKS_INVALID");
    this.name = "JWKSInvalid";
  }
}
function scenarioFor(token) {
  const scenario = globalThis.__mcpTokenOracle.byToken.get(token);
  if (!scenario) throw new Error("unknown fixture token");
  return scenario;
}
function verificationError(value) {
  if (value.className === "JWKSTimeout") return new JWKSTimeout(value.message);
  if (value.className === "JWKSInvalid") return new JWKSInvalid(value.message);
  if (value.className === "JOSEError") return new JOSEError(value.message, value.code);
  const error = new Error(value.message);
  error.name = value.name;
  if (value.code !== null) error.code = value.code;
  return error;
}
export const errors = { JOSEError, JWKSTimeout, JWKSInvalid };
export function decodeJwt(token) {
  const scenario = scenarioFor(token);
  globalThis.__mcpTokenOracle.current = scenario;
  scenario.calls.push({ method: "decode_untrusted_issuer", input: { token } });
  if (scenario.input.decodeError !== null) throw new Error(scenario.input.decodeError);
  return scenario.input.decodedClaims;
}
export function createRemoteJWKSet(url) {
  const scenario = globalThis.__mcpTokenOracle.current;
  scenario.jwksUri = String(url);
  return () => null;
}
export async function jwtVerify(token, _keys, options) {
  const scenario = scenarioFor(token);
  const keyIssuer = String(scenario.input.decodedClaims.iss).replace(/\\/+$/, "");
  scenario.calls.push({
    method: "verify_with_keys",
    input: {
      token,
      keyIssuer,
      acceptedIssuers: options.issuer,
      audience: options.audience,
      requiredClaims: options.requiredClaims,
    },
  });
  if (scenario.input.verificationFailure !== null) {
    throw verificationError(scenario.input.verificationFailure);
  }
  return { payload: scenario.input.verifiedClaims };
}
`;
const joseShimUrl = `data:text/javascript,${encodeURIComponent(joseShim)}`;
registerHooks({
  resolve(specifier, context, nextResolve) {
    if (specifier === "jose") return { url: joseShimUrl, shortCircuit: true };
    return nextResolve(specifier, context);
  },
});

globalThis.fetch = async () => {
  const current = globalThis.__mcpTokenOracle.current;
  const keyIssuer = String(current.input.decodedClaims.iss).replace(/\/+$/, "");
  current.keyIssuer = keyIssuer;
  return {
    status: 200,
    ok: true,
    json: async () => ({ issuer: keyIssuer, jwks_uri: `${keyIssuer}/jwks` }),
  };
};

const { createMcpTokenVerifier } = await import(
  pathToFileURL(resolve(factoryDist, "mcp/token.js")).href
);

function errorSnapshot(error) {
  return {
    className: error.constructor.name,
    name: error.name,
    message: error.message,
    code: error.code ?? null,
  };
}

function ordinaryError(value) {
  const error = new Error(value.message);
  error.name = value.name;
  if (value.code !== null) error.code = value.code;
  return error;
}

async function capture(entry) {
  entry.calls = [];
  entry.keyIssuer = null;
  globalThis.__mcpTokenOracle.current = entry;
  const options = {
    authorizationServers: entry.input.authorizationServers,
    resource: entry.input.resource,
    ...(entry.input.callerEnabled
      ? {
          resolveCaller: async ({ userId, orgId }) => {
            entry.calls.push({
              method: "resolve_caller",
              input: { userId, orgId },
            });
            if (entry.input.callerError !== null) {
              throw ordinaryError(entry.input.callerError);
            }
            return entry.input.callerResult;
          },
        }
      : {}),
  };
  try {
    const result = await createMcpTokenVerifier(options)(entry.input.token);
    return { name: entry.name, input: entry.input, oracle: { result, calls: entry.calls } };
  } catch (error) {
    return {
      name: entry.name,
      input: entry.input,
      oracle: { error: errorSnapshot(error), calls: entry.calls },
    };
  }
}

const captureData = { cases: [] };
for (const entry of scenarios) captureData.cases.push(await capture(entry));
process.stdout.write(`${JSON.stringify(captureData, null, 2)}\n`);
