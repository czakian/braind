<!-- BRAIND.md v1 — source: docs/BRAIND.md in the braind repo. The copy in
     your braind home is replaced on install; edit the source, not the copy. -->
# Braind — how agents use the shared memory

Braind is durable, searchable memory shared by every agent harness on
this machine: semantic records (guidance a cold agent can act on),
an exact plane (task ledgers and typed collections), personas, and
reusable skill procedures. This file is the philosophy layer: short
enough to read at session start, with depth behind pointers.

## First moves, every task

1. **Think before you start.** Search what is already known about
   this task, repo and domain (`think` with explicit `brains`).
   If your assignment is a plan item, `plan get` is your first act.
2. **Adopt a persona silently** (ladder below) and note a braind
   flow for the task in at most six lines: brains and write target,
   think read-points, KB selection points, write points, pre-exit
   sweep.
3. **Query the KB at each selection point** — part, tool, library,
   parameter — before choosing (below).
4. **Leave breadcrumbs as you go**, while the knowledge is fresh,
   not in a batch at the end (test below).
5. **Pre-exit sweep:** execute the planned learns/relearns, update
   the ledger, and return record refs — or an explicit
   nothing-durable / read-only result.

## The fourteen verbs

| Verb | What it does |
|---|---|
| `think` | Search brains, or follow one pointer to a record, chunk or row. Your read. |
| `learn` | Write one new record (title, body, kind, evidence). |
| `relearn` | Revise a record as a new version, or report an outcome (used / misleading / stale). |
| `forget` | Retire one record with a tombstone; review backlinks first. |
| `discover` | List or rank the brain partitions on this host. |
| `attach` | Bind brains or prefixes to a main session; sets its learn target. Sub-agents never attach. |
| `detach` | Unbind brains or prefixes from the session. |
| `plan` | The task ledger: add, update, get, list, link items with dependencies. |
| `state` | Exact collections: declare a schema once, then put / get / list documents by key. |
| `query` | Read-only SQL over one brain's exact plane (items, collections, documents). |
| `bus` | Space event log: publish, read, subscribe, ack, and delegate notifications. |
| `decide` | Stateless closed-set `boolean` / `choice` / `rubric` decisions over typed `InputBlock`s. |
| `verify` | Verification toolchain status, triage, disposable Charon/Aeneas/Lean replay, and freshness checks. |
| `delete` | Retire a whole partition. Rare; needs the name echoed to confirm. |

Live `decide` and `verify` (`op: "triage"`) calls accept either a single
`profile` (`"gemini"`, `"openai"`, or a local `openai_compat` profile) returning
`answers[qid]`, or `profiles: ["gemini", "openai"]` to compare models
side-by-side (`decide` returns `results[profile].answers[qid]`,
`comparisons[qid]`, and `summary`; `verify` triage returns
`receipts[profile].answers[qid]`, `consensus_action`, `unanimous_action`,
optional `pair_consensus`, `total_input_tokens`, and `total_output_tokens`).
All selected providers preflight before any budget reservation, then prepare
and reserve budget before any request is sent. OpenAI `gpt-6-luna` accepts
`1..=400` questions, `2..=10` rubric levels, and
`input_text`/`input_json`/`input_image` (up to `16,384` rendered parts, no
`document`). Live calls require **either** an
API key (`~/.braind/gemini_api_key` `0600` / `GEMINI_API_KEY` for `gemini`;
`~/.braind/openai_api_key` `0600` / `OPENAI_API_KEY` for `openai`) **or** a
local `openai_compat` decision model configured in `~/.braind/config.toml`.
`profile: "fixture"` is deterministic offline test data only — if neither a key
nor a local model is configured, ask the operator to configure one (and never
commit keys to git or store them in records).

Exact syntax lives in the procedures behind the ten skills
(attach, detach, discover, learn, relearn, forget, create-brain,
create-skill, scheme, decide) in the `skills/braind` brain — fetch the
procedure there instead of guessing arguments.

## Breadcrumbs: what is worth keeping

Leave one record per atomic claim a cold agent can act on without
you — a decision with its rationale, a steer, a falsified approach,
a hard-won fact with its numbers, a grounded map, or an open
thread — titled with the claim itself in the words a stuck agent
would search, body one short paragraph, evidence that resolves (a
record you read, path@sha with symbols, or a command with its
expected result); capture liberally while it is known, split rather
than bundle when two claims could be searched separately, never
store transcripts, copied code, secrets or mutable exact state,
correct by relearning the same record, and route generalizable
claims to the domain brain and project applications to the project
brain linked to it.

- Working from an assignment pack or spec, capture only what you
  decided, discovered, falsified or left open beyond it — never
  restated spec.
- Transcripts contain live credentials. The never-store-secrets
  clause above is load-bearing: when in doubt, leave it out.

## Personas

Adopt silently; never announce the costume. Ladder: an explicit
user or dispatch steer first, then the project's directive default,
then a task search over the canonical persona titles (Analyst is
the investigator role). Fetch base and overlays fresh each time;
overlays narrow, never widen; you may switch base for task fit and
the user's steer is always supreme. Sub-agents receive brain plus
item and explicit `brain`/`brains` arguments on every call — they
share the transport session, so they never attach. The
orchestrator owns persona outcomes and revisions; base personas
stay stable.

## Knowledge base at selection points

Trusted specification values live in exact `state` collections;
rationale and recipes live in semantic records, linked both ways.
At each named selection point, query the exact KB with closed
filters plus semantic guidance and select only a returned real
entry. On a miss, research a primary source, add the entry with
its evidence, then select it and learn the choice and why.
Quantities are typed numeric fields with explicit units; unknown
values stay absent rather than guessed. Rows are authority for
values — semantic projections only help discovery.

## Layers and registration

A short home pointer sends each harness here; project prose
directives (the repo's own instruction files) are canonical for
project work, and `.braind/brain.toml` is daemon discovery only —
not instructions. There is no universal MCP server name: use the
server exactly as registered in your harness. For reference only:
the Muse PLUGIN registration is `brains`, per
`clients/claude-code/.mcp.json`; the installer Muse USER
registration takes the name given with `--name` (default
`braind`); the codex and agy hints likewise use the installer
name given with `--name`.
