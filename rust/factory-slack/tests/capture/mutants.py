#!/usr/bin/env python3
"""Mutation sweep for factory-slack: every mutant must fail `cargo test`.

Usage: python3 tests/capture/mutants.py [scratch-dir]
Each mutant is one exact text replacement in a copy of the crate (default
~/.cache/factory-slack-mutants). A mutant is caught when the test run fails;
a mutant that fails to compile is an error of the sweep, not a catch.
"""
import os
import shutil
import subprocess
import sys
from pathlib import Path

CRATE = Path(__file__).resolve().parents[2]
SCRATCH = Path(sys.argv[1] if len(sys.argv) > 1 else Path.home() / ".cache/factory-slack-mutants")

# (id, file, old, new, nth) — nth selects the occurrence (0-based) when `old` appears more than once.
MUTANTS = [
    # Signature (src/signature.rs): timestamp window, NaN, version, base string, hex, constant-time compare.
    ("sig-window-301", "src/signature.rs", "MAX_SKEW_SECS: f64 = 300.0", "MAX_SKEW_SECS: f64 = 301.0", 0),
    ("sig-window-299", "src/signature.rs", "MAX_SKEW_SECS: f64 = 300.0", "MAX_SKEW_SECS: f64 = 299.0", 0),
    ("sig-window-inclusive", "src/signature.rs", "abs() > MAX_SKEW_SECS", "abs() >= MAX_SKEW_SECS", 0),
    ("sig-no-abs-future-passes", "src/signature.rs", "(now_secs - js_parse_int10(timestamp)).abs() > MAX_SKEW_SECS", "(now_secs - js_parse_int10(timestamp)) > MAX_SKEW_SECS", 0),
    ("sig-nan-refused", "src/signature.rs", "abs() > MAX_SKEW_SECS {", "abs() > MAX_SKEW_SECS || js_parse_int10(timestamp).is_nan() {", 0),
    ("sig-nan-accepted-as-fresh", "src/signature.rs", "abs() > MAX_SKEW_SECS {", "abs() > MAX_SKEW_SECS && js_parse_int10(timestamp).is_finite() {", 0),
    ("sig-base-version-prefix", "src/signature.rs", 'format!("v0:{timestamp}:{body}")', 'format!("v1:{timestamp}:{body}")', 0),
    ("sig-output-version-prefix", "src/signature.rs", 'format!("v0={}", hex(&digest))', 'format!("v1={}", hex(&digest))', 0),
    ("sig-base-order", "src/signature.rs", 'format!("v0:{timestamp}:{body}")', 'format!("v0:{body}:{timestamp}")', 0),
    ("sig-base-separator", "src/signature.rs", 'format!("v0:{timestamp}:{body}")', 'format!("v0:{timestamp}{body}")', 0),
    ("sig-hex-upper", "src/signature.rs", 'format!("{byte:02x}")', 'format!("{byte:02X}")', 0),
    ("sig-no-length-check", "src/signature.rs", "if left.len() != right.len() {\n        return false;\n    }\n", "", 0),
    ("sig-compare-inverted", "src/signature.rs", "acc | (a ^ b))\n        == 0", "acc | (a ^ b))\n        != 0", 0),
    ("sig-compare-and-fold", "src/signature.rs", "acc | (a ^ b))", "acc & (a ^ b))", 0),
    ("sig-compare-first-byte", "src/signature.rs", ".zip(right)", ".zip(right).take(1)", 0),
    ("sig-empty-timestamp-allowed", "src/signature.rs", "timestamp.filter(|value| !value.is_empty())", "timestamp.filter(|_| true)", 0),
    ("sig-empty-signature-allowed", "src/signature.rs", "signature.filter(|value| !value.is_empty())", "signature.filter(|_| true)", 0),
    ("sig-refusal-kind-swapped", "src/signature.rs", "Err(SignatureRefusal::Invalid)", "Err(SignatureRefusal::MissingHeaders)", 0),
    ("sig-secret-trimmed", "src/signature.rs", "new_from_slice(signing_secret.as_bytes())", "new_from_slice(signing_secret.trim().as_bytes())", 0),
    # Connect (src/connect.rs): OIDC state replay, token response, claims, projects, URLs.
    ("conn-window-short", "src/connect.rs", "STATE_REPLAY_WINDOW_MS: f64 = 600_000.0", "STATE_REPLAY_WINDOW_MS: f64 = 599_999.0", 0),
    ("conn-window-long", "src/connect.rs", "STATE_REPLAY_WINDOW_MS: f64 = 600_000.0", "STATE_REPLAY_WINDOW_MS: f64 = 600_001.0", 0),
    ("conn-prune-inclusive", "src/connect.rs", "*expires_at > now_ms);", "*expires_at >= now_ms);", 0),
    ("conn-no-prune", "src/connect.rs", "seen.retain(|_, expires_at| *expires_at > now_ms);", "", 0),
    ("conn-no-replay-check", "src/connect.rs", "if seen.contains_key(nonce) {", "if false {", 0),
    ("conn-no-window", "src/connect.rs", "now_ms + STATE_REPLAY_WINDOW_MS", "now_ms", 0),
    ("conn-ignores-response-ok", "src/connect.rs", "response.ok && is_truthy(body.get(\"ok\"))", "is_truthy(body.get(\"ok\"))", 0),
    ("conn-can-connect-always", "src/connect.rs", '"canConnect": self.oidc_enabled().is_some()', '"canConnect": true', 0),
    ("conn-iss-trailing-slash", "src/connect.rs", 'Some("https://slack.com")', 'Some("https://slack.com/")', 0),
    ("conn-aud-unchecked", "src/connect.rs", 'claim_str(&claims, "aud") == Some(oidc.client_id.as_str())', 'claim_str(&claims, "aud").is_some()', 0),
    ("conn-exp-inclusive", "src/connect.rs", "expires_at > now_ms)", "expires_at >= now_ms)", 0),
    ("conn-exp-unscaled", "src/connect.rs", "exp * 1000.0", "exp * 1.0", 0),
    ("conn-start-path-unencoded", "src/connect.rs", "encode_uri_component(&start_path)", "start_path.clone()", 0),
    ("conn-factory-unencoded-start", "src/connect.rs", "encode_uri_component(id)", "id.to_owned()", 0),
    ("conn-factory-unencoded-callback", "src/connect.rs", "encode_uri_component(id)", "id.to_owned()", 1),
    ("conn-code-empty-allowed", "src/connect.rs", 'query.get("code").filter(|code| !code.is_empty())', 'query.get("code")', 0),
    ("conn-iss-unchecked", "src/connect.rs", 'claim_str(&claims, "iss") == Some("https://slack.com")', 'claim_str(&claims, "iss").is_some()', 0),
    ("conn-projects-get-ignored", "src/connect.rs", "if !projects.get(org_id, &factory_project_id)? {", "if false {", 0),
    ("conn-projects-get-null-key", "src/connect.rs", "projects.get(org_id, &Value::String(id.to_owned()))?", "projects.get(org_id, &Value::Null)?", 0),
    ("conn-ui-origin-slash-kept", "src/connect.rs", "trim_one_trailing_slash(raw)", "raw", 0),
    # Events (src/event.rs): helper constants, filters, parsing.
    ("evt-typing-status", "src/event.rs", '"is thinking..."', '"is thinking"', 0),
    ("evt-muted-key", "src/event.rs", '"factory_muted"', '"factory_mute"', 0),
    ("evt-team-id-empty-kept", "src/event.rs", ".filter(|id| !id.is_empty())", ".filter(|_| true)", 0),
    ("evt-mute-trailing-kept", "src/event.rs", ".trim_end_matches(['.', '!'])", ".trim_end_matches(['!'])", 0),
    ("evt-thread-branch-trailing", "src/event.rs", '.find(|segment| !segment.is_empty())', '.find(|_| true)', 0),
    ("evt-error-message-empty-kept", "src/event.rs", "message.clone().filter(|text| !text.is_empty())", "message.clone()", 0),
    ("evt-unknown-error-text", "src/event.rs", '"Unknown error".to_owned()', '"Error".to_owned()', 0),
    ("evt-token-channel-dropped", "src/event.rs", '"here", "channel", "everyone"', '"here", "everyone"', 0),
    ("evt-handle-after-word-stripped", "src/event.rs", "let preceded_by_word = index > 0 && is_ascii_word(bytes[index - 1]);", "let preceded_by_word = false;", 0),
]

BUILD_ERRORS = ("error[E", "could not compile")


def sync_scratch():
    SCRATCH.mkdir(parents=True, exist_ok=True)
    for name in ("src", "tests", "Cargo.toml", "Cargo.lock"):
        src, dst = CRATE / name, SCRATCH / name
        if dst.is_dir():
            shutil.rmtree(dst)
        elif dst.exists():
            dst.unlink()
        if src.is_dir():
            shutil.copytree(src, dst)
        else:
            shutil.copy2(src, dst)


def run_tests():
    env = dict(os.environ, CARGO_NET_OFFLINE="true", CARGO_TARGET_DIR=str(SCRATCH.parent / "factory-slack-mutants-target"))
    proc = subprocess.run(
        ["cargo", "test", "--locked", "--offline", "-q"],
        cwd=SCRATCH, env=env, capture_output=True, text=True, timeout=900,
    )
    text = proc.stdout + proc.stderr
    return proc.returncode, text


def apply(file, old, new, nth):
    path = SCRATCH / file
    original = (CRATE / file).read_text()
    count = original.count(old)
    if count <= nth:
        raise SystemExit(f"anchor not found ({count} hits, want #{nth}): {old[:70]!r}")
    index = -1
    for _ in range(nth + 1):
        index = original.index(old, index + 1)
    path.write_text(original[:index] + new + original[index + len(old):])


def main():
    sync_scratch()
    code, text = run_tests()
    if code != 0:
        raise SystemExit(f"baseline failed:\n{text[-3000:]}")
    print(f"baseline: pass; {len(MUTANTS)} mutants", flush=True)
    caught, survivors, build = 0, [], []
    for mutant_id, file, old, new, nth in MUTANTS:
        sync_scratch()
        apply(file, old, new, nth)
        code, text = run_tests()
        if code == 0:
            survivors.append(mutant_id)
        elif any(marker in text for marker in BUILD_ERRORS):
            build.append(mutant_id)
        else:
            caught += 1
        print(f"{'caught  ' if code != 0 and mutant_id not in build else 'SURVIVED' if code == 0 else 'BUILD   '} {mutant_id}", flush=True)
    print(f"caught {caught}/{len(MUTANTS)}; survivors {survivors}; build-errors {build}")
    if survivors or build:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
