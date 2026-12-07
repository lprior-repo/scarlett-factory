# Planner Skill

Deterministic planning agent that decomposes complex work into atomic beads using the Intent CLI enhanced 16-section template.

## Files

- `SKILL.md` - Skill documentation and algorithm description
- `PROMPT.md` - AI usage guide with examples
- `skill-tools planner` - native Rust implementation of the state machine (replaces the retired Nushell `planner.nu`)
- `BEAD_TEMPLATE.md` - Template reference (symlinked from Intent CLI)

## Quick Start

```bash
# Set script path
P="skill-tools planner"

# Initialize planning session
$P init --session-id my-feature --description "Add user authentication"

# Add tasks (AI generates these)
echo '<task-json>' | $P add-task my-feature --task-json -

# Process all tasks (generate, validate, create beads)
$P process my-feature

# View results
$P report my-feature
```

## State Machine

```
INIT → ADD_TASKS → GENERATE → VALIDATE → CREATE → COMPLETE
```

Each phase is deterministic and produces auditable state in `~/.local/share/planner/sessions/`.

## Integration

- **Templates**: Uses `.beads/BEAD_TEMPLATE.md` from Intent CLI
- **Validation**: Tasks are checked against the `#Task` contract compiled into `skill-tools planner add-task`; beads are checked for non-empty content in `validate`
- **Persistence**: Creates beads via `bd create` command
- **State**: YAML session files for idempotency

## Requirements

- Nushell (nu)
- CUE (`cue` command)
- Beads daemon (`bd` command)
- Intent CLI repository (for templates and schemas)

## See Also

- `/tdd15` - TDD implementation workflow
- `/red-queen` - Adversarial testing
- `bd` - Bead database management
