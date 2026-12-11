# Decisions

## ADR-001: Attest 1 family: error-path
Status: accepted (2026-12-11)
Context: the ledger cannot prove this family complete (`error-path`: partial, 9 listed, 3 not listed)
Decision: attested by a person, because error-path sites are only enumerated in root capture drivers, not shipped app surface.
Consequences: `app lift` accepts the family as it is listed today; the attestation stops holding as soon as the ledger of the family changes, and a new one is then needed

## ADR-002: Attest 5 families: export, command, flag, route, env
Status: accepted (2026-12-11)
Context: the ledger cannot prove these families complete (`export`: partial, 3 listed, 3 not listed; `command`: unknown, 0 listed, 6 not listed; `flag`: unknown, 0 listed, 6 not listed; `route`: unknown, 0 listed, 6 not listed; `env`: partial, 7 listed, 9 not listed)
Decision: attested by a person, because The unenumerated sites for these families are in the root capture driver capture_github_intake_lookup.cjs, which requires a vendored @mastra/factory module from a cache path outside the repository. This capture driver is a test harness that records the original's behavior, not shipped application surface. The ledger cannot enumerate sites in out-of-repo vendored dependencies or capture-driver test harnesses as app obligations.
Consequences: `app lift` accepts the families as they are listed today; the attestation stops holding as soon as the ledger of any of them changes, and a new one is then needed
