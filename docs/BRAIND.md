<!-- BRAIND.md v1 — source: docs/BRAIND.md in the braind repo. The copy in
     your braind home is replaced on install; edit the source, not the copy. -->
# Braind — how agents use the shared memory

Braind is durable, searchable memory shared by every agent harness on this
machine: semantic records (guidance a cold agent can act on), an exact plane
(task ledgers and typed collections), personas, and reusable skill procedures.
This is the short session-start layer; depth lives behind pointers.

## First moves, every task

1. **Think before you start.** Search what is already known about this task,
   repo and domain (`think` with explicit `brains`); for a plan item, `plan get`
   is first.
2. **Adopt a persona silently** (ladder below) and note a short braind flow:
   brains/write target, think read-points, KB selection points, write points,
   pre-exit sweep.
3. **Query the KB at each selection point** — part, tool, library, parameter —
   before choosing.
4. **Leave breadcrumbs as you go**, while fresh, not batched at the end.
5. **Pre-exit sweep:** run planned learns/relearns, update the ledger, return
   record refs (or an explicit nothing-durable / read-only result).

## The twelve `brains` verbs (+ standalone MCP servers)

| Verb | What it does |
|---|---|
| `think` | Search brains, or follow one pointer to a record, chunk or row. |
| `learn` | Write one new record (title, body, kind, evidence). |
| `relearn` | Revise a record as a new version, or report an outcome (used / misleading / stale). |
| `forget` | Retire one record with a tombstone; review backlinks first. |
| `discover` | List or rank the brain partitions on this host. |
| `attach` | Bind brains or prefixes to a main session; sets its learn target. Sub-agents never attach. |
| `detach` | Unbind brains or prefixes from the session. |
| `plan` | Task ledger: add, update, get, list, link items with dependencies. |
| `state` | Exact collections: declare a schema once, then put / get / list documents by key. |
| `query` | Read-only SQL over one brain's exact plane (items, collections, documents). |
| `bus` | Space event log: publish, read, subscribe, ack, delegate notifications. |
| `delete` | Retire a whole partition. Rare; needs the name echoed to confirm. |

Standalone daemon-free MCP servers sit alongside `brains`: **`braind-decide`**
(`decide`: stateless closed-set `boolean` / `choice` / `rubric` calls over
typed `InputBlock`s), **`braind-prove-rs`** (`status`, `inspect_ir`, `triage`,
`check_spec`, `check`, `replay`, `freshness`: Rust IR extraction, `VERIFY_RUBRIC_V2`,
Kani vacuity, `brain-verify/manifest@2` clean-room replay), and **`lean4`**
(`lean-beam-mcp`: interactive Lean tactic stepping). Live `decide` needs
`~/.braind/gemini_api_key`/`GEMINI_API_KEY`,
`~/.braind/openai_api_key`/`OPENAI_API_KEY`, or a local `openai_compat` model; live
`triage` requires `zero_output_tokens == true` (`gemini` or `openai` `/v1/decisions`
only — `openai_compat` is rejected at preflight). `profile: "fixture"` is offline test
data only; never commit keys or store them in records. Outputs are uncalibrated
probabilistic estimates — not proofs. `braind-prove-rs` fails closed outside
`~/.braind/prove-rs.toml` `trusted_repo_roots`. Both `replay` and `check` return
`{profile, receipt}`. Consider any `profile.refactor_hint` and save only the inner
receipt. Use `receipt.proof_evidence_refs` for `learn`/`relearn` (`type: "proof"`). The
list is empty, with `receipt.proof_evidence_withheld` giving the reason, unless the
claims are proved and every negative control ran and passed. Exact syntax lives in the
eleven skills (`attach`, `detach`, `discover`, `learn`, `relearn`, `forget`,
`create-brain`, `create-skill`, `scheme`, `decide`, `prove-rs`) inside `skills/braind`.

## Fast checks and repeated searches

When you know the reference, ask `think` for `view: "record"` or
`view: "evidence"` directly. For a paged semantic search, keep the query
unchanged as you adjust the offset. Each loaded Candle encoder shares up to
32 recent query embeddings. Results, permissions and current record versions
are still read live. A new revision or tombstone needs no cache flush.
`learn` tracks title holders and maximum revision by the records table's
commit version. A gap forces a reload. Large histories fall back to filtered
reads after the index reaches its 16 MiB estimate per open partition.

To compare local store and search overhead, run
`cargo test -p braind --test knowledge_latency -- --ignored --nocapture`.
This uses a temporary home, a deterministic encoder and no network.
Measure the running MCP separately to include real model inference.

For a trusted manifest, use `braind-prove-rs.check` in an edit loop and pass
the returned `receipt` to `freshness`. Include `symbol` for review hints.
For independent evidence run `replay` with `memoize: false`.
See [verification and reuse](../verification/README.md#parallel-replay-and-local-caching).

## Breadcrumbs: what is worth keeping

Leave one record per atomic claim a cold agent can act on without you — a
decision with rationale, steer, falsified approach, hard-won fact with numbers,
grounded map, or open thread — titled with the claim in searchable words, body
one short paragraph, evidence that resolves (record, `path@sha`, command with
expected output, or proof `<rel-manifest.toml>#<Theorem>@<sha>`); split rather
than bundle when two claims could be searched separately, never store
transcripts, copied code, secrets or mutable exact state, correct by relearning
the same record, and route generalizable claims to the domain brain and project
applications to the project brain linked to it.

- From a spec/pack, keep only what you decided, discovered, falsified, or left
  open beyond it — never restated spec.
- Transcripts hold live credentials. Never store secrets.

## Personas

Adopt silently; never announce the costume. Ladder: explicit user or dispatch
steer, project directive default, then task search over canonical persona titles
(Analyst is investigator). Fetch base and overlays fresh; overlays narrow, never
widen; switch base for task fit; user steer is supreme. Sub-agents pass explicit
`brain`/`brains` args and never attach. Orchestrator owns persona revisions.

## Knowledge base at selection points

Trusted spec values live in exact `state` collections; rationale and recipes
live in semantic records, linked both ways. At each selection point, query the
exact KB with closed filters plus semantic guidance and select only a real
entry. On a miss, research a primary source, add it with evidence, then select
and learn why. Quantities are typed numeric fields with units; unknowns stay
absent. Rows are authority for values; projections only help discovery.

## Layers and registration

A short home pointer sends each harness here; repo prose directives are
canonical for project work, and `.braind/brain.toml` is daemon discovery only.
There is no universal MCP server name: use the one your harness registered
(`brains`, or `--name` side by side). The Claude Code PLUGIN ships no MCP server.
