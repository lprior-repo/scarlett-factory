// Capture the review status comment contracts from the installed
// @mastra/factory dist: renderReviewStatusComment, parseReviewStatusState,
// supersedesReviewStatus, isSessionUrl and gifAltText. Every rendered markdown
// byte, parsed state field, ordering decision and predicate result comes from
// the installed code; the script only shapes the synthetic views, bodies and
// states the original consumes. Writes tests/fixtures/review_status_comment.jsonl
// (one JSON object per line: name, op, input, expected).
//
//   MASTRA_LAB=<dir containing node_modules/@mastra/factory> TZ=UTC \
//     node tests/capture_review_status_comment.mjs [out.jsonl]
import { writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const lab = process.env.MASTRA_LAB ?? join(homedir(), ".cache/scarlett-VelvetIntegrate-lab");
const factory = join(lab, "node_modules/@mastra/factory");
const dist = join(factory, "dist");
const {
	REVIEW_STATUS_COMMENT_MARKER,
	gifAltText,
	isSessionUrl,
	parseReviewStatusState,
	renderReviewStatusComment,
	supersedesReviewStatus,
} = await import(
	pathToFileURL(join(dist, "integrations/github/review-status-comment.js")).href
);
if (REVIEW_STATUS_COMMENT_MARKER !== "<!-- mastra-factory-review-status -->") {
	throw new Error(`dist marker changed: ${REVIEW_STATUS_COMMENT_MARKER}`);
}

const HEX = "0123456789abcdef";
const HEAD40 = HEX.repeat(40).slice(0, 40);
const HEAD64 = HEX.repeat(4);
const REPO = "mastra-ai/factory";
const REQUESTED_AT = "2026-12-08T10:00:00.000Z";
const STARTED_AT = "2026-12-08T10:00:05.123Z";
const SESSION = "https://factory.ai/sessions/abc123";
const GIF = "https://factory.ai/anim/light.gif";
const GIF_DARK = "https://factory.ai/anim/dark.gif";
const RUN200 = "a".repeat(200);
const RUN201 = "a".repeat(201);

// Build a state object in the hidden-state key order (run, requestedAt, generation,
// attempt, phase, then optional startedAt, head, session) so JSON.stringify emits the
// same order the Rust port rebuilds.
function state(fields) {
	const { run, requestedAt, generation, attempt, phase, startedAt, head, session } = fields;
	return {
		run,
		requestedAt,
		generation,
		attempt,
		phase,
		...(startedAt === undefined ? {} : { startedAt }),
		...(head === undefined ? {} : { head }),
		...(session === undefined ? {} : { session }),
	};
}

function view(fields) {
	const { state, stats, reason, reviewerName, repository, gifUrl, gifDarkUrl } = fields;
	return {
		state,
		...(stats === undefined ? {} : { stats }),
		...(reason === undefined ? {} : { reason }),
		reviewerName,
		...(repository === undefined ? {} : { repository }),
		gifUrl,
		...(gifDarkUrl === undefined ? {} : { gifDarkUrl }),
	};
}

const CASES = [];
function add(name, op, input) {
	CASES.push({ name, op, input });
}

// --- gifAltText -------------------------------------------------------------
add("gif_alt_text_normal", "gifAltText", "Octocat");
add("gif_alt_text_empty", "gifAltText", "");
add("gif_alt_text_special", "gifAltText", "A & B <c>");

// --- isSessionUrl ------------------------------------------------------------
add("session_https", "isSessionUrl", "https://factory.ai/sessions/abc");
add("session_http", "isSessionUrl", "http://factory.ai/x");
add("session_host_only", "isSessionUrl", "https://factory.ai");
add("session_ftp", "isSessionUrl", "ftp://factory.ai/x");
add("session_upper_scheme", "isSessionUrl", "HTTPS://factory.ai/x");
add("session_empty_after_scheme", "isSessionUrl", "https://");
add("session_space", "isSessionUrl", "https://factory.ai/a b");
add("session_paren", "isSessionUrl", "https://factory.ai/a(b)");
add("session_angle", "isSessionUrl", "https://factory.ai/a<b>");
add("session_quote", "isSessionUrl", "https://factory.ai/a\"b");
add("session_backtick", "isSessionUrl", "https://factory.ai/a`b");

// --- render: queued ----------------------------------------------------------
add(
	"render_queued",
	"render",
	view({
		state: state({ run: "dec_r1", requestedAt: REQUESTED_AT, generation: 1, attempt: 1, phase: "queued" }),
		reviewerName: "Octocat",
		gifUrl: GIF,
	})
);

// --- render: reviewing (light only, startedAt + head) ------------------------
add(
	"render_reviewing_light",
	"render",
	view({
		state: state({
			run: "dec_r1",
			requestedAt: REQUESTED_AT,
			generation: 1,
			attempt: 1,
			phase: "reviewing",
			startedAt: STARTED_AT,
			head: HEAD40,
		}),
		reviewerName: "Octocat",
		gifUrl: GIF,
	})
);

// --- render: reviewing (dark + light, repository, session) -------------------
add(
	"render_reviewing_themed",
	"render",
	view({
		state: state({
			run: "dec_r1",
			requestedAt: REQUESTED_AT,
			generation: 2,
			attempt: 1,
			phase: "reviewing",
			startedAt: STARTED_AT,
			head: HEAD64,
			session: SESSION,
		}),
		reviewerName: "Octocat",
		repository: REPO,
		gifUrl: GIF,
		gifDarkUrl: GIF_DARK,
	})
);

// --- render: reviewing, no startedAt/head, special-char gifUrl ---------------
add(
	"render_reviewing_bare_escaped_urls",
	"render",
	view({
		state: state({ run: "dec_r1", requestedAt: REQUESTED_AT, generation: 1, attempt: 1, phase: "reviewing" }),
		reviewerName: "A & B <c>",
		gifUrl: "https://factory.ai/a&b\"c<d>e.gif",
		gifDarkUrl: "https://factory.ai/dark&\"x.gif",
	})
);

// --- render: retrying with escaped inline metadata ---------------------------
add(
	"render_retrying_reason",
	"render",
	view({
		state: state({ run: "dec_r1", requestedAt: REQUESTED_AT, generation: 2, attempt: 2, phase: "retrying" }),
		reviewerName: "Octocat",
		reason: "boom `err`\n\tsecond line & <tag>",
		gifUrl: GIF,
	})
);

// --- render: retrying without reason -----------------------------------------
add(
	"render_retrying_no_reason",
	"render",
	view({
		state: state({ run: "dec_r1", requestedAt: REQUESTED_AT, generation: 2, attempt: 1, phase: "retrying" }),
		reviewerName: "Octocat",
		gifUrl: GIF,
	})
);

// --- render: retrying with whitespace-only reason (trims to empty span) ------
add(
	"render_retrying_whitespace_reason",
	"render",
	view({
		state: state({ run: "dec_r1", requestedAt: REQUESTED_AT, generation: 2, attempt: 1, phase: "retrying" }),
		reviewerName: "Octocat",
		reason: "   ",
		gifUrl: GIF,
	})
);

// --- render: failed with reason, head footer ---------------------------------
add(
	"render_failed_reason",
	"render",
	view({
		state: state({
			run: "dec_r1",
			requestedAt: REQUESTED_AT,
			generation: 3,
			attempt: 1,
			phase: "failed",
			head: HEAD40,
		}),
		reviewerName: "Octocat",
		repository: REPO,
		reason: "provider timeout",
		gifUrl: GIF,
	})
);

// --- render: failed without reason ------------------------------------------
add(
	"render_failed_no_reason",
	"render",
	view({
		state: state({ run: "dec_r1", requestedAt: REQUESTED_AT, generation: 3, attempt: 1, phase: "failed" }),
		reviewerName: "Octocat",
		gifUrl: GIF,
	})
);

// --- render: cancelled with session footer -----------------------------------
add(
	"render_cancelled",
	"render",
	view({
		state: state({
			run: "dec_r1",
			requestedAt: REQUESTED_AT,
			generation: 1,
			attempt: 1,
			phase: "cancelled",
			session: SESSION,
		}),
		reviewerName: "Octocat",
		gifUrl: GIF,
	})
);

// --- render: completed approve, reviewed commit + duration -------------------
add(
	"render_completed_approve",
	"render",
	view({
		state: state({ run: "dec_r1", requestedAt: REQUESTED_AT, generation: 1, attempt: 1, phase: "completed" }),
		stats: { verdict: "approve", reviewedHeadSha: HEAD40, durationMs: 65000 },
		reviewerName: "Octocat",
		repository: REPO,
		gifUrl: GIF,
	})
);

// --- render: completed request changes, 64-char reviewed commit --------------
add(
	"render_completed_request_changes",
	"render",
	view({
		state: state({ run: "dec_r1", requestedAt: REQUESTED_AT, generation: 1, attempt: 1, phase: "completed" }),
		stats: { verdict: "request changes", reviewedHeadSha: HEAD64, durationMs: 125000 },
		reviewerName: "Octocat",
		repository: REPO,
		gifUrl: GIF,
	})
);

// --- render: completed, no verdict (records the missing-verdict line) --------
add(
	"render_completed_no_verdict",
	"render",
	view({
		state: state({
			run: "dec_r1",
			requestedAt: REQUESTED_AT,
			generation: 1,
			attempt: 1,
			phase: "completed",
			head: HEAD40,
			session: SESSION,
		}),
		reviewerName: "Octocat",
		gifUrl: GIF,
	})
);

// --- render: completed approve, zero duration --------------------------------
add(
	"render_completed_zero_duration",
	"render",
	view({
		state: state({ run: "dec_r1", requestedAt: REQUESTED_AT, generation: 1, attempt: 1, phase: "completed" }),
		stats: { verdict: "approve", durationMs: 0 },
		reviewerName: "Octocat",
		gifUrl: GIF,
	})
);

// --- render: completed approve, boundary durations (hour + sub-minute) -------
add(
	"render_completed_hour_duration",
	"render",
	view({
		state: state({ run: "dec_r1", requestedAt: REQUESTED_AT, generation: 1, attempt: 1, phase: "completed" }),
		stats: { verdict: "approve", durationMs: 3661000 },
		reviewerName: "Octocat",
		gifUrl: GIF,
	})
);
add(
	"render_completed_subminute_duration",
	"render",
	view({
		state: state({ run: "dec_r1", requestedAt: REQUESTED_AT, generation: 1, attempt: 1, phase: "completed" }),
		stats: { verdict: "approve", durationMs: 59999 },
		reviewerName: "Octocat",
		gifUrl: GIF,
	})
);

// --- render: completed approve, no repository (plain code span) --------------
add(
	"render_completed_no_repository",
	"render",
	view({
		state: state({ run: "dec_r1", requestedAt: REQUESTED_AT, generation: 1, attempt: 1, phase: "completed" }),
		stats: { verdict: "approve", reviewedHeadSha: HEAD40, durationMs: 1500 },
		reviewerName: "Octocat",
		gifUrl: GIF,
	})
);

// --- render: failed, very long reason (inlineCode truncation) ----------------
add(
	"render_failed_long_reason",
	"render",
	view({
		state: state({ run: "dec_r1", requestedAt: REQUESTED_AT, generation: 1, attempt: 1, phase: "failed" }),
		reviewerName: "Octocat",
		reason: `${HEX.repeat(40)} tail`,
		gifUrl: GIF,
	})
);

// --- parse: valid full state --------------------------------------------------
add(
	"parse_full",
	"parse",
	`<!-- mastra-factory-review-status -->\n<!-- mastra-factory-review-status:state {"run":"dec_r1","requestedAt":"${REQUESTED_AT}","generation":2,"attempt":1,"phase":"reviewing","startedAt":"${STARTED_AT}","head":"${HEAD40}","session":"${SESSION}"} -->\n`
);

// --- parse: valid minimal, zero counts (boundary) ----------------------------
add(
	"parse_minimal_zero",
	"parse",
	`<!-- mastra-factory-review-status:state {"run":"dec_r1","requestedAt":"${REQUESTED_AT}","generation":0,"attempt":0,"phase":"queued"} -->`
);

// --- parse: 64-char head valid ------------------------------------------------
add(
	"parse_head64",
	"parse",
	`<!-- mastra-factory-review-status:state {"run":"dec_r1","requestedAt":"${REQUESTED_AT}","generation":1,"attempt":1,"phase":"completed","head":"${HEAD64}"} -->`
);

// --- parse: malformed marker and field rejection -----------------------------
add("parse_no_prefix", "parse", "just a comment body");
add("parse_empty", "parse", "");
add("parse_null", "parse", null);
add("parse_bad_json", "parse", `<!-- mastra-factory-review-status:state {"run":"dec_r1", -->`);
add("parse_array", "parse", `<!-- mastra-factory-review-status:state [] -->`);
add("parse_number", "parse", `<!-- mastra-factory-review-status:state 42 -->`);
add("parse_null_json", "parse", `<!-- mastra-factory-review-status:state null -->`);
add("parse_missing_run", "parse", `<!-- mastra-factory-review-status:state {"requestedAt":"${REQUESTED_AT}","generation":1,"attempt":1,"phase":"queued"} -->`);
add("parse_run_bad_char", "parse", `<!-- mastra-factory-review-status:state {"run":"dec r1","requestedAt":"${REQUESTED_AT}","generation":1,"attempt":1,"phase":"queued"} -->`);
add("parse_run_too_long", "parse", `<!-- mastra-factory-review-status:state {"run":"${RUN201}","requestedAt":"${REQUESTED_AT}","generation":1,"attempt":1,"phase":"queued"} -->`);
add("parse_run_exactly_200", "parse", `<!-- mastra-factory-review-status:state {"run":"${RUN200}","requestedAt":"${REQUESTED_AT}","generation":1,"attempt":1,"phase":"queued"} -->`);
add("parse_requested_at_bad", "parse", `<!-- mastra-factory-review-status:state {"run":"dec_r1","requestedAt":"not-a-timestamp","generation":1,"attempt":1,"phase":"queued"} -->`);
add("parse_phase_invalid", "parse", `<!-- mastra-factory-review-status:state {"run":"dec_r1","requestedAt":"${REQUESTED_AT}","generation":1,"attempt":1,"phase":"running"} -->`);
add("parse_generation_fraction", "parse", `<!-- mastra-factory-review-status:state {"run":"dec_r1","requestedAt":"${REQUESTED_AT}","generation":1.5,"attempt":1,"phase":"queued"} -->`);
add("parse_generation_negative", "parse", `<!-- mastra-factory-review-status:state {"run":"dec_r1","requestedAt":"${REQUESTED_AT}","generation":-1,"attempt":1,"phase":"queued"} -->`);
add("parse_generation_string", "parse", `<!-- mastra-factory-review-status:state {"run":"dec_r1","requestedAt":"${REQUESTED_AT}","generation":"1","attempt":1,"phase":"queued"} -->`);
add("parse_attempt_bad", "parse", `<!-- mastra-factory-review-status:state {"run":"dec_r1","requestedAt":"${REQUESTED_AT}","generation":1,"attempt":1.5,"phase":"queued"} -->`);
add("parse_head_short", "parse", `<!-- mastra-factory-review-status:state {"run":"dec_r1","requestedAt":"${REQUESTED_AT}","generation":1,"attempt":1,"phase":"queued","head":"${HEAD40.slice(0, 39)}"} -->`);
add("parse_head_uppercase", "parse", `<!-- mastra-factory-review-status:state {"run":"dec_r1","requestedAt":"${REQUESTED_AT}","generation":1,"attempt":1,"phase":"queued","head":"${HEAD40.toUpperCase()}"} -->`);
add("parse_session_bad", "parse", `<!-- mastra-factory-review-status:state {"run":"dec_r1","requestedAt":"${REQUESTED_AT}","generation":1,"attempt":1,"phase":"queued","session":"ftp://factory.ai"} -->`);
add("parse_started_at_bad_omitted", "parse", `<!-- mastra-factory-review-status:state {"run":"dec_r1","requestedAt":"${REQUESTED_AT}","generation":1,"attempt":1,"phase":"queued","startedAt":"not-a-timestamp"} -->`);

// --- supersedes: empty existing ------------------------------------------------
add("supersedes_no_existing", "supersedes", {
	existing: null,
	next: state({ run: "dec_r1", requestedAt: REQUESTED_AT, generation: 1, attempt: 1, phase: "queued" }),
});

// --- supersedes: generation ordering ------------------------------------------
add("supersedes_generation_higher", "supersedes", {
	existing: state({ run: "dec_r1", requestedAt: REQUESTED_AT, generation: 1, attempt: 1, phase: "reviewing" }),
	next: state({ run: "dec_r1", requestedAt: REQUESTED_AT, generation: 2, attempt: 1, phase: "reviewing" }),
});
add("supersedes_generation_lower", "supersedes", {
	existing: state({ run: "dec_r1", requestedAt: REQUESTED_AT, generation: 2, attempt: 1, phase: "reviewing" }),
	next: state({ run: "dec_r1", requestedAt: REQUESTED_AT, generation: 1, attempt: 1, phase: "reviewing" }),
});

// --- supersedes: attempt ordering ---------------------------------------------
add("supersedes_attempt_higher", "supersedes", {
	existing: state({ run: "dec_r1", requestedAt: REQUESTED_AT, generation: 1, attempt: 1, phase: "reviewing" }),
	next: state({ run: "dec_r1", requestedAt: REQUESTED_AT, generation: 1, attempt: 2, phase: "reviewing" }),
});
add("supersedes_attempt_lower", "supersedes", {
	existing: state({ run: "dec_r1", requestedAt: REQUESTED_AT, generation: 1, attempt: 2, phase: "reviewing" }),
	next: state({ run: "dec_r1", requestedAt: REQUESTED_AT, generation: 1, attempt: 1, phase: "reviewing" }),
});

// --- supersedes: phase ordering and equal terminal rank ----------------------
add("supersedes_phase_forward", "supersedes", {
	existing: state({ run: "dec_r1", requestedAt: REQUESTED_AT, generation: 1, attempt: 1, phase: "reviewing" }),
	next: state({ run: "dec_r1", requestedAt: REQUESTED_AT, generation: 1, attempt: 1, phase: "completed" }),
});
add("supersedes_phase_backward", "supersedes", {
	existing: state({ run: "dec_r1", requestedAt: REQUESTED_AT, generation: 1, attempt: 1, phase: "completed" }),
	next: state({ run: "dec_r1", requestedAt: REQUESTED_AT, generation: 1, attempt: 1, phase: "reviewing" }),
});
add("supersedes_phase_equal_terminal", "supersedes", {
	existing: state({ run: "dec_r1", requestedAt: REQUESTED_AT, generation: 1, attempt: 1, phase: "completed" }),
	next: state({ run: "dec_r1", requestedAt: REQUESTED_AT, generation: 1, attempt: 1, phase: "failed" }),
});

// --- supersedes: different run ordering by requestedAt -----------------------
add("supersedes_run_later", "supersedes", {
	existing: state({ run: "dec_r1", requestedAt: "2026-12-08T10:00:00.000Z", generation: 1, attempt: 1, phase: "completed" }),
	next: state({ run: "dec_r2", requestedAt: "2026-12-08T11:00:00.000Z", generation: 1, attempt: 1, phase: "queued" }),
});
add("supersedes_run_earlier", "supersedes", {
	existing: state({ run: "dec_r2", requestedAt: "2026-12-08T11:00:00.000Z", generation: 1, attempt: 1, phase: "queued" }),
	next: state({ run: "dec_r1", requestedAt: "2026-12-08T10:00:00.000Z", generation: 1, attempt: 1, phase: "completed" }),
});

// --- supersedes: timestamp tie broken by run lexicographic order -------------
add("supersedes_tie_run_greater", "supersedes", {
	existing: state({ run: "dec_r1", requestedAt: REQUESTED_AT, generation: 1, attempt: 1, phase: "completed" }),
	next: state({ run: "dec_r2", requestedAt: REQUESTED_AT, generation: 1, attempt: 1, phase: "queued" }),
});
add("supersedes_tie_run_lesser", "supersedes", {
	existing: state({ run: "dec_r2", requestedAt: REQUESTED_AT, generation: 1, attempt: 1, phase: "queued" }),
	next: state({ run: "dec_r1", requestedAt: REQUESTED_AT, generation: 1, attempt: 1, phase: "completed" }),
});

// --- supersedes: unparsable requestedAt (NaN) drops the write ----------------
add("supersedes_next_nan", "supersedes", {
	existing: state({ run: "dec_r1", requestedAt: REQUESTED_AT, generation: 1, attempt: 1, phase: "completed" }),
	next: state({ run: "dec_r2", requestedAt: "not-a-timestamp", generation: 1, attempt: 1, phase: "queued" }),
});
add("supersedes_existing_nan", "supersedes", {
	existing: state({ run: "dec_r1", requestedAt: "not-a-timestamp", generation: 1, attempt: 1, phase: "completed" }),
	next: state({ run: "dec_r2", requestedAt: REQUESTED_AT, generation: 1, attempt: 1, phase: "queued" }),
});
add("supersedes_both_nan", "supersedes", {
	existing: state({ run: "dec_r1", requestedAt: "not-a-timestamp", generation: 1, attempt: 1, phase: "completed" }),
	next: state({ run: "dec_r2", requestedAt: "also-not-a-timestamp", generation: 1, attempt: 1, phase: "queued" }),
});

const captured = CASES.map(({ name, op, input }) => {
	let expected;
	switch (op) {
		case "gifAltText":
			expected = gifAltText(input);
			break;
		case "isSessionUrl":
			expected = isSessionUrl(input);
			break;
		case "render":
			expected = renderReviewStatusComment(input);
			break;
		case "parse": {
			const parsed = parseReviewStatusState(input);
			expected = parsed === undefined ? null : parsed;
			break;
		}
		case "supersedes":
			expected = supersedesReviewStatus(input.existing ?? null, input.next);
			break;
		default:
			throw new Error(`unknown op: ${op}`);
	}
	return { name, op, input, expected };
});

const out =
	process.argv[2] ?? new URL("./fixtures/review_status_comment.jsonl", import.meta.url).pathname;
writeFileSync(out, `${captured.map((case_) => JSON.stringify(case_)).join("\n")}\n`);
console.log(`captured ${captured.length} review-status-comment cases -> ${out}`);