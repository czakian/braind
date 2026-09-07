# braind v1 — Design Record

Status: **draft for review** · Supersedes `docs/DESIGN.md` (v0, retained as
history) · Base: tag `v0-daemon-final`, strip commit `2ad54e7`.

v1 was not designed forward from ambition; it was designed backward from
falsification. Eight observations from sustained use of a comparable system
each deleted a v0 subsystem (§9). What remains is small on purpose:

> **A brain is a directory. Knowledge is immutable and searched. State is
> exact and queried. One thin daemon serves the host; sessions attach
> partitions to compose their search space. Sessions are fresh. Lifecycle
> is selection.**

---

## 1. Principles

1. **Selection over inference.** No mechanism may infer what an explicit,
   discrete choice can state: attachment instead of relevance-guessing,
   time windows instead of decay, shadowing instead of mutation, fresh
   sessions instead of context inheritance, dispatch-by-judgment instead of
   drift telemetry.
2. **Two planes.** *Knowledge* is semantic: immutable, append-only,
   embedded, found by meaning. *State* is exact: enumerated, counted,
   transitioned atomically, in SQL. Rows are never knowledge; records are
   never state machines.
3. **Nothing is authoritative in an index.** The global catalog, the shadow
   index, the link index, and every vector are derived — rebuildable by
   scanning the partition. Losing an index costs a rescan, never data.
4. **One thin daemon per host, no lifecycle freight.** A single `braind`
   process serves every session over MCP; a session attaches partitions to
   compose its merged search space. The daemon is a *serving layer only* —
   no scheduler, no maintenance jobs, no telemetry sidecars, no
   repair-on-open state. Its stores are crash-safe by construction
   (SQLite WAL + Lance atomic appends), so killing it at any moment loses
   nothing and restarting it is boring. What v0 proved unsustainable was
   lifecycle-by-daemon, not serving-by-daemon.
5. **Loud refusals.** Closed vocabularies (kinds, tiers, outcomes,
   statuses) and unknown-key refusal carry over from v0 unchanged.

## 2. Storage layout

```
~/.braind/
  config.toml                # model pin, device, port, defaults (small)
  braind.lock                # flock: exactly one daemon per host
  token                      # bearer token, 0600, generated on first start
  catalog.sqlite             # global index of partitions — derived, rebuildable
  brains/
    <name>/                  # ONE BRAIN PARTITION — self-contained, portable
      state.sqlite           # exact plane: manifest, ledger, feedback, derived indexes
      knowledge.lance/       # semantic plane: lancedb db dir
        records.lance/       #   one row per record VERSION (immutable append)
        chunks.lance/        #   one row per embedded chunk (the retrieval unit)
        state_index.lance/   #   projections of ledger rows into the vector space
```

A partition is **portable by copy** (`cp -r`, rsync, git-lfs) and
**droppable by rm**; the catalog notices on rescan. `.braind/brain.toml`
in a repo maps cwd → brain name for auto-attach (kept from v0).

Concurrency and consistency: the daemon is **the only writer on the
host** (a second daemon is excluded by `braind.lock`), so writer
exclusion is an in-process per-brain mutex, not a cross-process
protocol. **Partitions load once and are shared**: one Lance dataset
handle, one state.sqlite connection pool, one set of warm caches per
partition, however many sessions attach it. Because every read and write
flows through that shared handle, writes are **read-after-write visible
to all sessions on the host** — a `learn` from one session is in every
other session's next `think`, with no invalidation protocol. Cross-host
consistency is explicitly eventual: partitions move by copy + rescan.
Offline tools (migration, distillation) run as MCP clients of the daemon
rather than opening partitions behind its back; anything that must touch
files directly takes `braind.lock` first (i.e. runs while the daemon is
down). Readers never mutate on open — there is no crash repair, because
nothing tears: Lance appends are atomic at the manifest level and SQLite
owns its own WAL.

## 3. Identity, versions, shadowing

Every record has two ids (ULIDs) and an explicit order key:

- **`entity_id`** — stable across the record's whole life. Assigned at
  first `learn`, shared by every later revision and by the tombstone.
- **`version_id`** — unique per write. ULIDs are *not* the ordering key:
  their timestamp is millisecond-granular, so same-ms writes (rapid
  revisions, bulk migration) would make `max(version_id)` ambiguous.
- **`rev`** — a per-entity integer revision counter (1, 2, 3, …),
  assigned under the brain's write mutex. *Newest-wins is `max(rev)`
  within an entity* — deterministic and human-readable.

**All mutation verbs become appends:**

| v0 verb | v1 semantics |
|---|---|
| `relearn` (patch **or** supersede) | append a new version with the same `entity_id`, `reason` required — the storage-level patch/supersede distinction disappears; newest wins |
| `forget` | append a version with `tombstone = true` (reason required); physical reclamation happens only at compaction |
| `feedback` (rides `relearn {ref, outcome}`) | append a row to `state.sqlite feedback`; folded into the utility term at read time — records are never touched |

**The shadow index** (`state.sqlite shadow`) maps `entity_id → (current
version_id, current rev, tombstoned)`. It is *derived*: rebuildable by a
single scan of `records.lance` (group by entity, max rev). `think`
applies it as a residual post-filter (§8 — the searchable chunk set is
already pruned to current versions, so this only covers the crash
window); `expand`/`relearn`/`forget` use it to resolve refs. It exists so
`records.lance` stays pure-append while reads stay exact. Freshness:
state.sqlite stores the Lance dataset version it was built against; a
mismatch on open triggers an incremental catch-up scan.

## 4. Time windows and pinning

Retrieval scope = **pinned ∪ window**, applied as Lance predicates:

- `tier = 'seed'` records are **pinned** — always in scope (personas,
  procedures, curated knowledge never age out).
- A whole brain can be pinned via its manifest (`pinned = 1`: toolbox,
  personas) — exempt from windowing entirely.
- `learned`-tier records are scoped by window: brain manifest sets
  `default_window_days` (NULL = unbounded), overridable per attach and per
  query (`filter.window`).
- A window applies to the **current version's** `created_at` — a January
  entity revised in July is in a 90-day window; unrevised January entities
  age out unless seed-tier.

**Distillation** is the sole surviving lifecycle job, offline and optional:
compress an aged window into seed-tier summary records (tier inheritance:
strongest input tier wins — distilling one seed input yields seed), then
compact (physically drop shadowed versions, tombstoned entities, and
distilled-away learned records). Run by hand or a cron one-shot; the system
is correct without it, just fatter.

## 5. Lance schemas (semantic plane)

`records` is append-only history — the truth of the semantic plane.
`chunks` and `state_index` are **searchable indexes of the current
versions only**: a revision write deletes the shadowed version's chunk
rows, and a description re-embed deletes the item's old projection
(principled by "nothing authoritative in an index" — and it keeps stale
versions from ever crowding a top-K pool; see §8). `DIM` and the ColBERT
dim come from the model pin in the brain manifest; **vectors from
different models never mix** — a model migration is a rebuild of the
Lance tables (nothing authoritative is lost; bodies re-embed).

**`records`** — one row per version, never deleted outside compaction:

| column | type | notes |
|---|---|---|
| entity_id | string | ULID, stable |
| version_id | string | ULID, unique per write (not the order key) |
| rev | int64 | per-entity revision counter — **the order key**: newest-wins = max(rev) |
| created_at | timestamp | version write time (windowing key) |
| kind | string | closed vocab (fact, procedure, insight, decision, metric, episode, source, skill, persona) |
| tier | string | `seed` \| `learned` |
| title | string | dup-gated against *current* versions at learn |
| body | string | markdown |
| topics | list\<string\> | |
| tags | list\<string\> | |
| confidence | float32 | clamped [0,1] |
| needs_evidence | bool | |
| evidence | string | JSON array (v0 shape) |
| links | string | JSON array; refs are brain-qualified `brain:entity_id` |
| origin | string | JSON: host, session, actor |
| tombstone | bool | tombstone versions retire the entity |
| reason | string | why this version exists (required for revisions/tombstones) |

**`chunks`** — one row per embedded chunk of a **current** version (the
retrieval unit; the v0 chunker is reused unchanged — ~300 tok,
structure-aware, breadcrumbs). Revision writes delete the prior version's
rows; tombstones delete the entity's rows:

| column | type | notes |
|---|---|---|
| version_id, entity_id | string | join keys (entity denormalized) |
| chunk_index | int32 | |
| breadcrumb, text | string | |
| dense | fixed_size_list\<float32, DIM\> | ANN-indexable |
| colbert | binary | f16 rows × colbert_dim (halves footprint; MaxSim loss negligible) |
| colbert_tokens | int32 | row count of the matrix |
| created_at, tier, kind | (denorm) | predicate pushdown for window/pin/filter |
| topics, tags | list\<string\> (denorm) | filter pushdown |
| confidence | float32 (denorm) | pushes `filter.min_confidence` into candidate selection — sound because confidence only changes via revision, so it is version-static |

**`state_index`** — projections of ledger rows (§6); one row per item,
the old row deleted whenever a description edit re-embeds:

| column | type | notes |
|---|---|---|
| item_ref | string | `items:<id>` back-reference — **the row answers** |
| text | string | the embedded description (stable part only) |
| dense / colbert / colbert_tokens | as chunks | |
| description_hash | string | re-embed only when the description changes; envelope assembly cross-checks it as a residual staleness guard |
| embedded_at | timestamp | |

Search mode: **flat scan** until a partition exceeds ~50k chunks (v0's §4
stance held: exact brute force is design-conformant at this scale), then a
Lance IVF index built at compaction time. Embedding failure isolation
carries over: batch → per-text retry → empty vector + warn; an
unembeddable record must never brick a brain (empty-dense chunks are
skipped in stage 1, exactly as v0).

## 6. state.sqlite schemas (exact plane)

`PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;` — one schema for every
brain; a plan brain simply *uses* the ledger heavily.

```sql
-- Self-description: the partition is the truth the catalog scans.
CREATE TABLE manifest (
  key   TEXT PRIMARY KEY,          -- schema_version, brain, description,
  value TEXT NOT NULL              -- scope (host|project|plan), parent,
);                                 -- model, model_revision, model_dim,
                                   -- pinned (0|1), default_window_days,
                                   -- created_at, lance_version (shadow freshness)

-- THE LEDGER: exact operational state. item_type is a short free slug
-- ('phase', 'bug', 'task', 'decision', 'escalation', ...); status is CLOSED.
CREATE TABLE items (
  id          INTEGER PRIMARY KEY,
  item_type   TEXT NOT NULL,
  title       TEXT NOT NULL,
  description TEXT NOT NULL DEFAULT '',   -- the (only) embedded part
  -- No stored 'ready': readiness is DERIVED (deps done — the frontier
  -- query), and storing it would invite drift between flag and fact.
  status      TEXT NOT NULL DEFAULT 'open'
              CHECK (status IN ('open','in_progress','blocked','done','dropped')),
  priority    INTEGER NOT NULL DEFAULT 0,
  data        TEXT NOT NULL DEFAULT '{}', -- JSON escape hatch (typed fields win over time)
  created_at  TEXT NOT NULL,
  updated_at  TEXT NOT NULL
);

CREATE TABLE item_deps (                  -- the execution DAG
  item_id     INTEGER NOT NULL REFERENCES items(id),
  requires_id INTEGER NOT NULL REFERENCES items(id),
  PRIMARY KEY (item_id, requires_id)
);

CREATE TABLE item_events (                -- append-only transition history
  id        INTEGER PRIMARY KEY,
  item_id   INTEGER NOT NULL REFERENCES items(id),
  at        TEXT NOT NULL,
  actor     TEXT NOT NULL,                -- host/session/agent
  from_status TEXT, to_status TEXT,
  note      TEXT
);

CREATE TABLE item_refs (                  -- deterministic task <-> artifact wiring
  item_id  INTEGER NOT NULL REFERENCES items(id),
  ref_type TEXT NOT NULL CHECK (ref_type IN ('commit','record','file')),
  ref      TEXT NOT NULL,                 -- sha | brain:entity_id | repo path
  at       TEXT NOT NULL,
  PRIMARY KEY (item_id, ref_type, ref)
);

-- Feedback events: folded into the blend's utility term at read time.
CREATE TABLE feedback (
  id        INTEGER PRIMARY KEY,
  entity_id TEXT NOT NULL,
  outcome   TEXT NOT NULL CHECK (outcome IN ('used','misleading','stale')),
  at        TEXT NOT NULL,
  actor     TEXT NOT NULL,
  note      TEXT
);

-- Write-intent markers (§8): recorded before a version's chunk rows are
-- appended, cleared in the same transaction that updates the derived
-- indexes. A leftover row identifies a crashed write's orphan chunks
-- exactly, so open/catch-up deletes them by version_id.
CREATE TABLE pending_writes (
  version_id TEXT PRIMARY KEY,
  entity_id  TEXT NOT NULL,
  at         TEXT NOT NULL
);

-- Migration-written, durable (NOT derivable from v1 data): v0 record ids
-- that collapsed into an entity; ref resolution falls back to this so
-- external `brain:ulid` refs (memories, docs) still resolve.
CREATE TABLE aliases (
  old_id    TEXT PRIMARY KEY,
  entity_id TEXT NOT NULL
);

-- DERIVED (rebuildable by scanning knowledge.lance — never authoritative):
CREATE TABLE shadow (
  entity_id          TEXT PRIMARY KEY,
  current_version_id TEXT NOT NULL,
  current_rev        INTEGER NOT NULL,
  tombstoned         INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE link_index (                 -- backlinks + topic-neighbor leads
  from_entity TEXT NOT NULL,
  rel         TEXT NOT NULL,
  to_ref      TEXT NOT NULL,              -- brain-qualified
  PRIMARY KEY (from_entity, rel, to_ref)
);
```

**Ledger frontier query** (what the orchestrator's ready-set becomes):

```sql
SELECT i.* FROM items i WHERE i.status = 'open'
AND NOT EXISTS (SELECT 1 FROM item_deps d JOIN items r ON r.id = d.requires_id
                WHERE d.item_id = i.id AND r.status <> 'done')
ORDER BY i.priority DESC, i.id;
```

**Projection contract:** an item's `description` is embedded into
`state_index` (with `item_ref` back-reference) on create and on
description edit (hash-gated). Volatile fields — status, priority,
assignee, data — are **never embedded**, so a status flip costs zero
re-embeds and search can never surface a stale status: *the vector space
finds, SQL answers.* At envelope-assembly time a state hit re-reads its
row and renders current truth.

The projection is a **derived index, never a write**: the SQL row commits
first and is authoritative; the projection is built under the brain's
write lock in the same `plan` call (mutation + projection are one unit, so
interleaved writes cannot leave the index holding an older description).
A projection that cannot be built (embedder outage) is **deferred, not
failed** — the caller gets its committed item with `projection:
"deferred"` (else `"current"` / `"unchanged"`), never an error that
invites a duplicate add. Recovery is **hash-driven and marker-free**: the
daemon reconciles `state_index` against the rows (`description_hash` vs
the live description; orphans dropped) at brain open and on the next
ledger write after a deferral. Because ledger rows carry none of the
record vocabulary, a `think` that filters on `kind`, `topics`, `tags` or
`min_confidence` searches records only — a state hit would violate the
filter it passed. `data` is stored as JSON text and returned as the JSON
value it holds; `update` refuses a blank title (creation's invariant holds
across updates).

**Dispatch contract: the ledger wires the code to the task
deterministically.** An assignment is never prose restated in a dispatch
prompt — it is `brain` + item id, and the dispatched agent's first act is
`plan {op: get}`: title, description, deps, data, and event history come
back exact, identical for every reader, immune to the prompt-drift that
v0's dispatch-template records were built to fight. The wiring runs both
ways through `item_refs`: the executor's commits (`ref_type = 'commit'`),
the records it learns (`'record'`), and the files it touches (`'file'`)
attach to the item, so *which code implements this task* and *which task
explains this commit* are single SQL queries. The gate operates on the
same rows — status transitions append events, the gated sha lands as a
commit ref, and a successor orchestrator resumes the run from the ledger
alone. Knowledge still flows only through search; the ledger carries
`record` refs *into* the semantic plane, never bodies.

## 7. catalog.sqlite (global)

```sql
CREATE TABLE brains (
  name         TEXT PRIMARY KEY,
  path         TEXT NOT NULL,
  description  TEXT NOT NULL DEFAULT '',
  scope        TEXT NOT NULL,            -- host | project | plan
  parent       TEXT,
  pinned       INTEGER NOT NULL DEFAULT 0,
  model        TEXT NOT NULL,
  model_dim    INTEGER NOT NULL,
  record_count INTEGER NOT NULL DEFAULT 0,
  item_count   INTEGER NOT NULL DEFAULT 0,
  last_scan_at TEXT NOT NULL
);
CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);  -- last_full_scan, schema_version
```

Strictly an index over `brains/*/state.sqlite` manifests. `rescan` rebuilds
it from scratch; dropping a partition directory and rescanning *is* the
delete flow; copying one in and rescanning *is* the import flow.

## 8. Runtime and MCP surface

One binary: **`braind`** — one daemon per host, streamable-HTTP MCP on
loopback (`http://127.0.0.1:<port>/mcp`, bearer token at
`~/.braind/token`, 0600). The daemon owns the encoder (loaded once,
CUDA if available, CPU otherwise) and the shared partition handles;
every session on the host shares both.

**Sessions ride the MCP transport itself.** Streamable HTTP assigns an
`Mcp-Session-Id` at `initialize`, and conforming clients (Claude Code
included) echo it on every request automatically. The daemon keys attach
state to that id: `attach` binds `{brains, per-brain windows}` to
the session, composing its **merged search space** — `think` searches the
union, `learn` targets the session's write brain, and explicit
`brains`/`brain` args always override. This deletes v0's entire
static-header apparatus: no custom `X-Braind-Session`, no SessionStart
bootstrap hook injecting the attach set. Sessions are ephemeral process
memory — idle ones expire, and a daemon restart simply means clients
re-initialize and re-attach (nothing durable lives in a session).

**The transport session is a *default scope*, not an isolation
guarantee.** Claude Code sub-agents inherit the parent's MCP client — no
fresh `initialize` — so a root session and its dispatched agents can
share one `Mcp-Session-Id`, and an `attach` by one would reshape the
space of all. The contract therefore is: interactive sessions lean on
the transport-session attach set for convenience; **dispatched agents
always pass explicit `brains`/`brain` args** (the braind-agent dispatch
contract mandates it, and every tool honors explicit args over session
state). Fresh session + search stays the only dispatch model; what's
shared is the daemon's warm partitions, never conversational context —
and never, implicitly, the parent's attach set.

**The agent-facing API is eight skills; the wire API is nine MCP tools.**

Agents see the verbs as plugin skills — `braind:attach`, `braind:detach`,
`braind:delete`, `braind:discover`, `braind:plan`, `braind:learn`,
`braind:relearn`, `braind:forget` — because skills get progressive
disclosure: one description line in the session's skill listing, the full
playbook loaded only on invoke. Each skill carries its verb's *judgment
protocol* (what to attach and how wide, how to classify and evidence a
learn, revision vs feedback, when a tombstone is wrong) and drives the
matching daemon tool. `think` is deliberately **not** a skill: search is
a reflex, not a workflow — agents call the tool directly, guided by the
ambient plugin instructions. The v0 `commands/` stub + `skills/` playbook
split collapses into this one set: the skills *are* the API definition,
shipped with the plugin and versioned in git (the v0 live-fetch-from-
toolbox flywheel is dropped — see §11).

Beneath the skills, nine MCP tools on the `braind` server. Deliberately
few and rich: every tool schema rides in every session's context, so
sub-operations live in args (closed vocabularies, unknown ops refused
loudly) rather than in tool count. Refs are `brain:entity_id` for
knowledge and `brain:items:<id>` for ledger rows.

*Knowledge plane:*

| tool | shape | semantics |
|---|---|---|
| `braind:think` | `{query, brains?, n?, filter?: {kind, topics, tags, min_confidence, window}, budget_tokens?, offset?, include_stale?, focus?}` **or** `{ref, view?}` | one verb, two modes: **search** (envelopes over the session's merged space, may include state hits rendered from live rows; rank-based `focus` report kept — no locus block) and **expand** (progressive disclosure of one ref: record, outline, evidence, chain) |
| `braind:learn` | `{brain?, title, body, kind, topics?, tags?, evidence?, links?, confidence?, tier?}` | version 1 of a new entity; title dup-gated against current versions; `brain` defaults to the session's write target and **refuses** when neither is set — the write destination is never guessed |
| `braind:relearn` | `{ref, changes?, reason?, outcome?}` | `changes` + `reason` appends a revision (newest wins — no patch/supersede split); `outcome` alone (`used` \| `misleading` \| `stale`) appends a feedback event; both at once is refused. A revision inherits the current version's evidence, which must PARSE — a malformed stored blob refuses (`changes.evidence` is the repair path), never launders into "no evidence" |
| `braind:forget` | `{ref, reason, hard?}` | appends a tombstone version; `hard` records a durable drop intent (`pending_hard_forgets`) **before** the tombstone publishes — a crash between the two can only leave an intent on a live entity, which heal rolls back, never acts on; a failed publish rolls it back inline. `hard` on an already-tombstoned entity is the retry path (marks the intent, reports `already_tombstoned`); a soft forget on one refuses. Compaction performs the physical drop and clears the intent |

*Partition plane:*

| tool | shape | semantics |
|---|---|---|
| `braind:attach` | `{brains?, cwd?, auto?, window?, create?, write?}` | bind partitions to this MCP session, composing its merged search space; per-brain `window` override; `create: true` creates-then-attaches a named missing brain (subsumes v0 `create_brain`); `write` names the session's default `learn` target, validated against the prospective union of prior + new attachments BEFORE anything is opened or created (a refusal leaves the session untouched); attachments and the write target land in ONE session update, and the auto-attach cwd default is decided under that same lock so it can never clobber a concurrent explicit choice. Refuses a partition whose model pin differs from the host's (fix: `braind reembed <brain>`) |
| `braind:detach` | `{brains}` | unbind from the session |
| `braind:discover` | `{query?, rescan?}` | the catalog verb: list partitions with manifest detail (description, scope, model, counts, pinned, windows); `query` filters; `rescan` rebuilds the catalog from `brains/` (how a copied-in partition appears) |
| `braind:delete` | `{brain, confirm: "<brain name>"}` | retire a partition: daemon drains sessions, closes handles, removes the directory, updates the catalog; refuses without the echoed confirm |

*Exact plane:*

| tool | shape | semantics |
|---|---|---|
| `braind:plan` | `{brain, op, ...}` with `op ∈ add \| update \| get \| list \| link` | the ledger, one verb: `add {item_type, title, description?, priority?, requires?, data?}`; `update {id, status?, title?, description?, priority?, data?, add_refs?: [{type, ref}], note?}` (status change appends an event, description change queues re-projection, refs wire commits/records/files to the task); `list {item_type?, status?, ready?}` (`ready` runs the frontier query); `get {id}` (row + deps + refs + recent events — **the dispatch contract**: an assignment is `brain` + id, fetched exact); `link {id, requires}` (refuses cycles) |

Export/import are **not tools**: a partition is a directory, so `cp`/rsync
is the transport and `discover {rescan}` is the registration. The
repo-safe markdown/JSONL interchange survives as the git-facing seed
format, read by a `braind corpus import` CLI subcommand that runs as an
ordinary MCP client of the daemon. Humans can open `state.sqlite` with
the `sqlite3` CLI freely; agents go through the typed surface.

**think pipeline (v1):** encode query (dense + ColBERT, `tokio::join!`) →
per attached brain, Lance search on `chunks.dense` with pushed-down
predicates (window ∪ pinned, kind/topics/tags, min_confidence — all
denormalized on chunks) → union top-K. The chunk set contains only
current versions by construction (§5), so the top-K pool cannot be
crowded by obsolete revisions; the shadow index is applied as a cheap
residual filter covering only the crash window between a `records`
append and its chunk delete → parallel small-K search of `state_index`
tables (skipped when the query filters on record vocabulary, §6) →
MaxSim rerank (existing `Reranker`, f16 matrices decoded; an **empty**
matrix — the write path's encoder-failure isolation — is a valid shape
scoring 0, never an abort) →
blend `0.7·z(MaxSim) + 0.1·conf + 0.1·recency + 0.1·utility` (utility
now derived from feedback events) → envelope assembly under token budget
with cursor paging and leads from `link_index` + topic neighbors.
Everything after Lance candidate fetch is the surviving v0 code in
`brain-embed/retrieval.rs`, minus the in-memory corpus index.

**learn pipeline — ordered so the `records` append is the publication
point:** take the brain's in-process write mutex → derive `rev` from
`records.lance` (max rev for the entity, read from the **authoritative
table** — never from the shadow cache, which a prior partial failure
could have left one step behind) → chunk → embed (isolation semantics
per §5) → **(0)** record a write intent — a `pending_writes` row keyed
by the new version_id — in state.sqlite → **(1)** append `chunks` rows →
**(2)** append the `records` row — the version now exists → **(3)**
delete the shadowed prior version's `chunks` rows → **(4)** update
`shadow` + `link_index` + manifest `lance_version` and clear the intent
in one SQLite transaction → release. The write is immediately visible to
every session (shared handles, §2). Lance commits are atomic per table,
not across tables; the ordering plus the intent marker makes every
window harmless: dying after (1) leaves orphan chunks that never
surface (no `records` row), and the leftover intent identifies them
*exactly*, so open/catch-up deletes them by version_id instead of
letting repeated interrupted writes occupy top-K candidate slots until
an optional compaction; dying after (2) leaves the old version's chunks
searchable until catch-up completes the delete; dying after (3) leaves
stale derived indexes that the `lance_version` mismatch heals on next
open. If a post-publication step — (3) or (4) — errors *without killing
the daemon*, the writer runs inline catch-up for that entity before
releasing the mutex, and poisons the partition handle (further writes
refuse until reopen) if the catch-up itself fails — so a subsequent
write can never mint a duplicate `rev`. No path loses data or publishes
a chunkless current version.

## 9. Removed, and why

| v0 subsystem | killed by |
|---|---|
| The daemon's lifecycle freight: scoped job tokens, persistent session registry, harvest queue, the static-header workaround (custom `X-Braind-Session` + SessionStart bootstrap + port-parsing hooks) | *"out-of-process daemons are not sustainable"* — the unsustainable part was lifecycle-by-daemon and its bolted-on session plumbing. The thin serving daemon **returns** in v1 (shared encoder, shared partitions, host-wide read-after-write); sessions ride the MCP transport's own `Mcp-Session-Id` instead of custom headers |
| Journal WAL (hash chains, torn-tail repair, refuse-wipe), snapshot store, per-brain mutation locks | *"lifecycle management has been problematic"* — mutation-based lifecycle is what all of it protected; immutable append + SQLite's WAL + derived indexes delete the problem |
| Maintenance scheduler + jobs (dream, reground, dedupe, prune, promote, synthesize, observe, deepen, overseer) | lifecycle-by-selection: windows and shadowing replace decay/reground/tombstone jobs; distillation survives as an optional offline one-shot |
| Locus telemetry (EMA centroids, step-drift, seams, anchor drift) and centroid-ranked `suggest_brains` | *"centroids and all the orchestration for that is largely useless"* — distance concentration in 1024-d makes the signal noise, and no decision ever needed it over discrete signals |
| /agentic-fork: fork dispatch, curated context base, dilution routing, re-persona protocol | *"what really works is search retrieval and a fresh session"* — inherited context is a prediction; retrieval is a measurement; a fork's knowledge is unauditable |
| Plan-as-brain control state (charters/phases/status as records, dispatch templates) | *"a local sql-style database … plan ledger, working state"* — probabilistic retrieval of operational state is how an orchestrator loses a phase; the DAG is three SQL tables |
| Bespoke vector cache (`vectors.rs`), full-snapshot store rewrites | *"learns can simply get stored in lance-db"* — records and vectors live together, columnar, versioned; the v0 "Lance later" ticket became the design |

Do **not** rebuild these from `docs/DESIGN.md`, the v0 tag, or the
NotebookLM corpus; they are retained as history, and this table is the
tombstone reason.

## 10. Build strategy

New crate `brain-store` (rusqlite bundled + lancedb + arrow); `brain-core`
and `brain-embed` unchanged; `braind` reborn as the thin daemon binary.

1. **P1 — partition store** (`brain-store`): create/open, schema
   migrations, manifest, shadow/link rebuild-from-scratch and
   incremental catch-up. Tests: crash-orphan heal (Lance ahead of SQLite),
   rebuild equivalence.
2. **P2 — knowledge plane**: Lance tables, learn/relearn/forget write
   path with embedding isolation, Lance-backed candidate fetch wired into
   the surviving rerank/blend/assemble code. Evals gate: `brain-evals`
   grows a Lance-backed mode (HashEmbedder over a temp partition) and the
   frozen fixture floor must hold — same corpus, same queries, new store.
3. **P3 — daemon runtime**: `braind` binary — loopback streamable-HTTP
   MCP, bearer token, daemon-singleton flock, transport-session attach
   (`Mcp-Session-Id`), shared partition handles, knowledge verbs, catalog.
   Port the v0 hardening tests that still apply (refusal semantics,
   budget/cursor behavior, unembeddable-record isolation, two-daemon
   exclusion) plus new ones: attach-isolation between concurrent
   sessions, read-after-write visibility across sessions.
4. **P4 — exact plane**: ledger tables + the `plan` verb + projections +
   state hits in think; frontier-query tests against a scripted DAG, and
   a dispatch-contract round-trip test (add item → dispatch by id → get
   → attach commit/record refs → gate → resume from rows alone).
5. **P5 — migration & seeding**: v0 importer (parse v0 store snapshots
   from `~/.braind` directly — the record JSON shape is unchanged),
   `braind corpus import` for `skills/` + `personas/`, catalog rescan.
6. **P6 — client cutover**: plugin `.mcp.json` points at the v1 daemon
   (same URL shape as v0, minus every session workaround); restructure
   the plugin around the **eight `braind:*` skills** (collapsing the v0
   `commands/` stubs + `skills/` playbooks into one set), which also
   retires the `suggest_brains`/`maintenance` calls and journal-era
   guarantees flagged by the two Codex P2s on `2ad54e7`; smoke grows a
   live round-trip again. Onyx: **replace** the v0 unit with the v1
   daemon and remove the stale hooks — strictly after the in8-proving
   freeze lifts.

Each phase lands green (tests + clippy + fmt + evals) before the next
starts; P2 is the risk phase (arrow/lancedb API surface) and gets spiked
first if version churn bites.

## 11. Decided-by-default (flag if you disagree)

- ColBERT matrices stored **f16** (space halves; MaxSim delta negligible).
- **Flat scan** below ~50k chunks; IVF at compaction beyond that.
- Ledger `status` vocabulary is closed at five values (`open`,
  `in_progress`, `blocked`, `done`, `dropped` — readiness is derived,
  never stored); `item_type` is a free slug; `data` JSON is the escape
  hatch until a field earns a column.
- Plan = its own brain partition (scope `plan`, parent = project brain):
  retiring a plan drops its ledger *and* its vector space together.
- No `suggest_brains` replacement in v1.0 — `discover` + descriptions
  + explicit judgment; revisit only on felt need.
- Utility term = saturating fold of feedback events
  (`used`:+1, `misleading`:−2, `stale`:−1, tanh-squashed) — simple,
  monotone, replaceable.
- Transport = streamable HTTP on loopback with a bearer token, sessions
  via `Mcp-Session-Id` (a unix socket was considered; HTTP wins on MCP
  client compatibility, and the transport session id is the feature that
  matters). Sessions idle-expire; expiry only costs a re-attach.
- Session state is the *only* daemon-resident state, and it is
  reconstructible by the client in one call — the deploy/restart friction
  that froze v0 deploys cannot recur by design.
- Skills ship with the plugin, versioned in git — the v0 two-path stub
  (live playbook fetch from the toolbox brain, embedded fallback) is
  dropped: it bought in-place playbook evolution at the cost of an
  unpinned API surface. The toolbox brain remains an ordinary knowledge
  partition; changing the API means changing the repo.
- `think` and `expand` are one MCP tool with two shapes (query mode /
  ref mode); `feedback` rides `relearn {ref, outcome}` — an outcome
  report is a belief update about a record.
- **One model pin per host.** A merged search space encodes the query
  once, so every attached partition must share the host's model pin;
  `attach` refuses mismatches and `braind reembed <brain>` rebuilds a
  partition's Lance tables under the host model (also the general
  model-migration path).
- **v0 migration mapping** (P5): each v0 supersede chain collapses into
  one v1 entity — versions in chain order (`rev` 1..n), newest current;
  tombstones carry; standalone records become single-version entities
  keeping their v0 record id as `entity_id`. Chain members' ids cannot
  all survive as the one `entity_id`, so migration runs a **link rewrite
  pass** (every internal `brain:ulid` ref is mapped through the chain
  table) and writes the leftovers into the partition's `aliases` table —
  external refs (memories, docs, other hosts) resolve through it at
  `think`/`expand` time.
- **Ledger concurrency**: last-write-wins on fields (SQLite serializes;
  the event log makes conflicts visible), with an optional
  `expect_status` CAS arg on `plan update` for transitions that must not
  race — finalized in P4.
- **One binary, subcommands**: `braind` (serve, the default) plus
  `braind corpus import`, `braind migrate` (v0 stores), `braind reembed`,
  `braind distill` — the non-serve subcommands run as MCP clients of the
  daemon, or standalone by taking `braind.lock` while it is down.
- **Write policy is convention, not enforcement**: v0's scoped job
  tokens do not return; "executors write only where directed" lives in
  the skill playbooks and dispatch prompts, audited via the ledger's
  event log and record origins.
