// Captures the pure Slack event helpers from the original @mastra/factory package.
// Usage: node events.mjs <lab>/@mastra/factory/dist/integrations/slack/slack.js < events.inputs.jsonl > ../fixtures/slack_events.jsonl
// The helpers are not exported, so each top-level function (and constant) is
// lifted verbatim from slack.js by name and evaluated in isolation; none of them
// touches an import.
import { readFileSync } from "node:fs";

const source = readFileSync(process.argv[2], "utf8");

function lift(name) {
	const start = source.search(new RegExp(`^function ${name}\\(`, "m"));
	if (start < 0) throw new Error(`missing function ${name}`);
	const end = source.indexOf("\n}\n", start);
	return source.slice(start, end + 3);
}

function liftConst(name) {
	const match = source.match(new RegExp(`^const ${name} = (.*);$`, "m"));
	if (!match) throw new Error(`missing const ${name}`);
	return `const ${name} = ${match[1]};`;
}

const helpers = new Function(
	[
		lift("rawTeamId"),
		lift("threadBranch"),
		lift("preDispatchErrorDetails"),
		lift("typedText"),
		lift("muteCommand"),
		liftConst("EARLY_TYPING_STATUS"),
		liftConst("MUTED_KEY"),
		"return { rawTeamId, threadBranch, preDispatchErrorDetails, typedText, muteCommand, EARLY_TYPING_STATUS, MUTED_KEY };",
	].join("\n"),
)();

function thrownFrom(input) {
	switch (input.kind) {
		case "error": {
			const error = Object.assign(new Error(), { message: input.message });
			if ("cause" in input) error.cause = input.cause;
			return error;
		}
		case "string":
			return input.message;
		case "object":
			return { message: input.message };
		default:
			return undefined;
	}
}

function run(fn, input) {
	const text = input.text;
	const rawText = input.raw_text;
	const message = { text, raw: rawText === undefined ? undefined : { text: rawText } };
	switch (fn) {
		case "raw_team_id":
			return helpers.rawTeamId(input.raw);
		case "typed_text":
			return helpers.typedText(message);
		case "mute_command":
			return helpers.muteCommand(message);
		case "thread_branch":
			return helpers.threadBranch(input.thread_id);
		case "pre_dispatch_error_details":
			return helpers.preDispatchErrorDetails(thrownFrom(input));
		case "early_typing_status":
			return helpers.EARLY_TYPING_STATUS;
		case "muted_key":
			return helpers.MUTED_KEY;
		default:
			throw new Error(`unknown fn ${fn}`);
	}
}

for (const line of readFileSync(0, "utf8").split("\n")) {
	if (!line.trim()) continue;
	const { fn, input } = JSON.parse(line);
	const expected = run(fn, input) ?? null;
	process.stdout.write(`${JSON.stringify({ fn, input, expected })}\n`);
}
