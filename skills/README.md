# `skills/` — the toolbox seed corpus

This directory is **not runtime source**. Nothing here is loaded by braind directly, and
nothing here is what an agent reads at the moment it runs `/learn` or a maintenance job.

Per [DESIGN.md §10](../docs/DESIGN.md#10-skills--learn-think-relearn-forget): a skill
playbook is itself knowledge, and knowledge lives in the database, not in static files.
These Markdown files are the **seed corpus** for a global `toolbox` brain (per-domain
toolboxes work the same way). Installing the plugin (or running `braind seed` /
`import_corpus` against the toolbox brain) ingests this directory and distills each file
into a `kind: skill` record — proper title, `topics: ["toolbox/<verb>"]`, body, and
evidence — living in the toolbox region exactly like any other record.

From that point on, **this directory is stale by design**. The imported records are the
source of truth, and they improve in place through the flywheel described in §10 and
§12.6, without anyone touching a file here:

- `feedback` on a skill record measures whether the playbook actually worked, and ranks
  competing playbooks for the same task via `utility`.
- `relearn` (patch or supersede, per the §10 rule of thumb) is how a playbook gets
  corrected — by a human, by dream's replay noticing a playbook fail in a transcript, or
  by re-ground re-running a playbook's embedded commands in the evidence sandbox.
- `promote` lifts a project-local playbook into the global toolbox once it generalizes.

A stub (`/learn`, `/think`, …) always fetches its *current* playbook from the toolbox at
invocation time (`think { filter: { kind: "skill" }, ... }` scoped to the verb's topic,
then `expand`) rather than reading these files — the files are only ever the day-zero
seed. Each stub embeds a fallback copy of its playbook so an unreachable daemon degrades
the skill instead of losing it; that fallback is generated from these files, not hand
synced.

## Layout

```text
skills/
├── README.md          # this file
├── learn.md            \
├── think.md             |
├── relearn.md            > one playbook per core verb (DESIGN §10)
├── forget.md             |
├── brains.md             |
├── seed.md                > seeding protocol (§12.5)
├── dev.md                 # persona adoption (§10.2)
├── plan.md                # plan = a plan-scoped brain: charter, contracts, phase DAG
├── agentic.md             # /agentic root loop: frontier dispatch, focus guard, investigators
├── agentic-fork.md     /  # /agentic-fork: dilution-aware routing, curated base, fork dispatch
└── jobs/               # maintenance job prompts (§12.2-§12.3) — also toolbox records,
    ├── observe.md      # fetched at spawn time by the scheduler runner, not read from
    ├── prune.md         # disk at run time
    ├── dedupe.md
    ├── reground.md
    ├── synthesize.md
    ├── deepen.md
    ├── promote.md
    └── dream.md
```

## Conventions

Every playbook carries YAML frontmatter:

```yaml
---
title: <human-readable name>
topics: ["toolbox/<verb>"]        # or "toolbox/jobs/<job>" for maintenance prompts
kind: skill
requires:
  mcp_servers: ["brains"]
---
```

The body is imperative, judgment-bearing instructions — not a restatement of what the
MCP tool already does mechanically. Per §12.1's division of labor: the server (braind)
handles mechanics (candidate queries, embedding, locking, atomic mutation, journaling);
the playbook exists to carry the judgment an agent applies on top — which candidate is a
true duplicate, whether a correction changed meaning or just wording, which cluster
actually distills into one lesson. Playbooks reference real MCP tool names and argument
names from [DESIGN.md §9](../docs/DESIGN.md#9-mcp-tool-surface) so they can be followed
literally, and stay in the 30-80 line range so they read like a checklist, not a manual.
