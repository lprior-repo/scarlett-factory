// Captures verifySlackRequest from the original @mastra/slack package.
// Usage: node signature.mjs <lab>/@mastra/slack/dist/index.js < signature.inputs.jsonl > ../fixtures/slack_signature.jsonl
// Signature placeholders: "@sign:<secret>" and "@signUpper:<secret>" are
// replaced by the HMAC over `signedBody ?? body` (upper-cased for the latter).
import { createHmac } from "node:crypto";
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

const { verifySlackRequest } = await import(pathToFileURL(process.argv[2]).href);
const realNow = Date.now;

function signatureFor(secret, timestamp, body) {
	return `v0=${createHmac("sha256", secret).update(`v0:${timestamp}:${body}`).digest("hex")}`;
}

function resolveSignature(input) {
	const match = /^@(sign|signUpper):(.*)$/.exec(input.signature);
	if (!match) return input.signature;
	const mac = signatureFor(match[2], input.timestamp, input.signedBody ?? input.body);
	return match[1] === "signUpper" ? mac.toUpperCase() : mac;
}

for (const line of readFileSync(0, "utf8").split("\n").filter(Boolean)) {
	const { name, input } = JSON.parse(line);
	const signature = resolveSignature(input);
	Date.now = () => input.nowMs;
	let expected;
	try {
		expected = verifySlackRequest({ signingSecret: input.signingSecret, timestamp: input.timestamp, body: input.body, signature });
	} finally {
		Date.now = realNow;
	}
	const { signedBody, ...rest } = input;
	console.log(JSON.stringify({ name, input: { ...rest, signature }, expected }));
}
