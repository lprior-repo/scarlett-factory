import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

const factoryDist = process.env.FACTORY_DIST ?? resolve(import.meta.dirname, "../../../node_modules/@mastra/factory/dist");
const { createWorkosMcpCallerResolver } = await import(
  pathToFileURL(resolve(factoryDist, "mcp/caller.js")).href,
);

const scenarios = [
  {
    name: "active_membership_uses_canonical_user_and_profile",
    input: {
      request: { userId: "request-user", orgId: "org-1" },
      user: {
        id: "canonical-user",
        firstName: "Ada",
        lastName: "Lovelace",
        email: "ada@example.test",
        profilePictureUrl: "https://example.test/ada.png",
      },
      memberships: [{ organizationId: "org-1" }, { organizationId: "org-2" }],
      userError: null,
      membershipsError: null,
    },
  },
  {
    name: "membership_for_another_org_returns_no_caller",
    input: {
      request: { userId: "request-user", orgId: "org-1" },
      user: { id: "canonical-user" },
      memberships: [{ organizationId: "org-2" }],
      userError: null,
      membershipsError: null,
    },
  },
  {
    name: "typed_user_not_found_returns_no_caller",
    input: {
      request: { userId: "request-user", orgId: "org-1" },
      user: null,
      memberships: [{ organizationId: "org-1" }],
      userError: { name: "Error", message: "user missing", status: 404 },
      membershipsError: null,
    },
  },
  {
    name: "other_user_error_propagates",
    input: {
      request: { userId: "request-user", orgId: "org-1" },
      user: null,
      memberships: [{ organizationId: "org-1" }],
      userError: { name: "Error", message: "user service unavailable", status: 503 },
      membershipsError: null,
    },
  },
  {
    name: "membership_error_precedes_user_error",
    input: {
      request: { userId: "request-user", orgId: "org-1" },
      user: null,
      memberships: [],
      userError: { name: "Error", message: "user service unavailable", status: 503 },
      membershipsError: { name: "Error", message: "membership service unavailable", status: 502 },
    },
  },
  {
    name: "absent_profile_fields_stay_absent",
    input: {
      request: { userId: "request-user", orgId: "org-1" },
      user: { id: "canonical-user" },
      memberships: [{ organizationId: "org-1" }],
      userError: null,
      membershipsError: null,
    },
  },
  {
    name: "empty_profile_fields_are_omitted",
    input: {
      request: { userId: "request-user", orgId: "org-1" },
      user: {
        id: "canonical-user",
        firstName: "",
        lastName: "",
        email: "",
        profilePictureUrl: "",
      },
      memberships: [{ organizationId: "org-1" }],
      userError: null,
      membershipsError: null,
    },
  },
  {
    name: "empty_first_name_is_filtered_without_trimming",
    input: {
      request: { userId: "request-user", orgId: "org-1" },
      user: {
        id: "canonical-user",
        firstName: "",
        lastName: " Roe",
        email: "",
        profilePictureUrl: "https://example.test/roe.png",
      },
      memberships: [{ organizationId: "org-1" }],
      userError: null,
      membershipsError: null,
    },
  },
];

function errorFrom(value) {
  if (value === null) return null;
  const error = new Error(value.message);
  error.name = value.name;
  if (value.status !== null) error.status = value.status;
  return error;
}

async function capture(scenario) {
  const calls = [];
  const { input } = scenario;
  const userManagement = {
    getUser(userId) {
      calls.push({ method: "getUser", input: { userId } });
      const error = errorFrom(input.userError);
      return error === null ? Promise.resolve(input.user) : Promise.reject(error);
    },
    listOrganizationMemberships(request) {
      calls.push({ method: "listOrganizationMemberships", input: request });
      const error = errorFrom(input.membershipsError);
      return error === null
        ? Promise.resolve({ data: input.memberships })
        : Promise.reject(error);
    },
  };

  try {
    const result = await createWorkosMcpCallerResolver(userManagement)(input.request);
    return { name: scenario.name, input, oracle: { result, calls } };
  } catch (error) {
    return {
      name: scenario.name,
      input,
      oracle: {
        error: {
          name: error.name,
          message: error.message,
          status: error.status ?? null,
        },
        calls,
      },
    };
  }
}

const captureData = { cases: await Promise.all(scenarios.map(capture)) };
process.stdout.write(`${JSON.stringify(captureData, null, 2)}\n`);
