# First storage packet: rejected as incomplete

Worker: `GroundStorage3090`; exact requested model `local-3090-llama/qwen3.8-27b-uncensored:high`.
Transcript: `history://GroundStorage3090`.

Observed successful reads: local GPU root/grounding guide, books AGENTS/BEST_PRACTICES, Holzman, functional-rust and Fjall roots; native FTS and exact JSONL passage; commit body and narrowed reopen-test body. No file writes, Python, recursive delegation or check execution appear in the transcript.

The first packet correctly resolves the complete book identity, pinned Fjall version, strict batch setting and test assertions. It explicitly marks the test unverified and distinguishes orderly reopening from a crash test.

Rejected against the frozen rubric because:

- No target AGENTS read appears. A manifest grep finds the Fjall version but does not load the manifest's full applicable constraints.
- No applicable skill-reference reads appear, including functional-rust's AI verification doctrine.
- The returned packet omits applicable corpus rule IDs.
- It says “What the test proves” despite not running it. Source inspection establishes what is asserted, not a passing result.
- It suggests `persist_strict()` and batch `.strict()` should share a sync boundary without reading the former implementation. That remains an inference, not established path parity.

Skill correction: expand applicable references and target instructions into a concrete per-task read plan, require per-path read/unread/failed status, and reject packets/patches without actual tool-read evidence. Original failure retained; no grading criteria weakened. A fresh worker is used for any retry rather than claiming the previously failing 3090 resume path is repaired.
