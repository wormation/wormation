---
name: spec-driven-development
description: Drive non-trivial Wormation features from numbered plans and architecture decision records (ADRs) in the sibling specs repository. Use when drafting or refining a spec, choosing roadmap work, implementing or reviewing an existing plan, or verifying and archiving completed work.
---

# Spec-driven development

## Find the plan

- Start at the Wormation code repository root (`git rev-parse --show-toplevel`). Plans live in the separate Git checkout at `../specs` relative to that root. Read its `AGENTS.md` and `roadmap.md` before working on a plan. The code repository's `AGENTS.md` governs implementation.
- If working in a linked worktree, look beside the main code checkout if there is no sibling `specs` checkout. Confirm that the specs path is its own Git root before editing. If it is unavailable, report the missing checkout and keep any draft explicitly provisional; do not create a replacement `specs/` directory in the code repository.
- Search `plans/ideas/`, `plans/active/`, `plans/postponed/`, `plans/archive/` and `plans/declined/` by ID and topic. Reuse an idea, active plan or postponed plan for the same work. Before implementing a postponed plan, check its **Resume when** condition and resume it as described in the specs `AGENTS.md`. Use archived plans for context and compatibility; give substantial follow-up work its own plan. Routine fixes and maintenance do not need a new plan unless the user asks for one.
- Search `../specs/adr/` by topic and affected component, even if the plan does not link to an ADR. Read relevant records and check their scope and status. Follow accepted decisions, treat proposals as open questions, and follow supersession links to the current decision.
- When choosing what to work on, use the roadmap's priorities and the plan's dependencies. For entries marked **Validate first**, demonstrate the gap or migration impact before deciding whether to implement.

## Write or refine the spec

For a new non-trivial feature, write `plans/active/NNN-slug.md` before implementing. Allocate the next zero-padded number after the highest ID across all five plan directories. Recheck them for collisions before saving.

Follow neighboring plans. Start with `# NNN — Title` and a metadata line in the form `Status: draft · Milestone: … · Depends on: …`, linking dependencies by plan ID. Use `draft` while the scope or feasibility is unsettled, `planned` when the work is defined, and `in progress` when implementation starts.

- **Goal and scope:** Describe the problem, intended result, and relevant exclusions.
- **Architecture decisions:** Link relevant ADRs from the plan using `../../adr/<filename>.md`. Explain how accepted decisions constrain the design and flag any assumptions that depend on a proposal.
- **Contract and implementation:** Record observable behavior and the affected components. Specify defaults, limits, errors, compatibility, and data or API changes where relevant. Reuse existing primitives and consult the affected code before prescribing a design.
- **Acceptance:** State how to observe success and verify failure paths or regressions. Use representative fixtures where appropriate. For performance work, name the benchmark scenario, baseline, and metric or budget.

Update `roadmap.md` when adding, renumbering, postponing, resuming, or archiving a plan. Keep milestone, priority or completion markers, and links consistent. A planning-only request ends with the plan and roadmap edits.

## Implement and verify

1. Compare the plan and its dependencies with applicable ADRs and the current implementation. Check for work already done and for contract drift. Resolve conflicts with accepted decisions and material scope or contract changes with the user before implementing the affected work.
2. Set the plan to `in progress` when implementation begins. Use the normal product entry points and follow the code repository's architecture and conventions. In particular, keep tenant queries scoped, keep worker data bounded to the current node, add new SQL migrations for schema changes, and change Protobuf at the source and regenerate with `just proto` when the API changes.
3. Verify the acceptance criteria through the affected entry points. Run focused checks and the applicable project gates from the code checkout, such as `just lint`, `just test`, `just test-db` for Postgres-backed behavior, `just licenses` for dependency changes, or `just docs-ci` for docs changes. Update user-facing docs and the Unreleased changelog as appropriate. Record what passed and which checks remain blocked or unrun.

## Close the plan

Once the agreed scope is implemented, its acceptance criteria are verified, and the implementation conforms to applicable accepted ADRs:

1. Set `Status: done` and move the plan to `plans/archive/` with the same filename. Leave incomplete work active and note the outstanding criteria. If it cannot continue until something changes, suggest postponing it as described in the specs `AGENTS.md`.
2. In the same specs change, update `roadmap.md` with the archive link and completion state, preserving relevant priority and dependency information. Search for references to the old path and fix links affected by the move, including relative dependency links inside the moved plan.
3. Review both Git diffs separately. Report the plan ID and location, what shipped, and the verification results. Keep specs changes in the specs repository and implementation changes in the code repository.
