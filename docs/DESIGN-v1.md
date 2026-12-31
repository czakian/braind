# braind v1 — Design Record

Status: **revised 2026-09-07** — P1–P4 built against the original draft;
this revision folds the UX/API refinement (hierarchical names and origin,
the nine user-facing skills, data standards and corpus navigation,
collections and the unified query surface, view descriptors, bridges) and
re-plans the remaining phases (§11) · Supersedes `docs/DESIGN.md` (v0,
retained as history) · Base: tag `v0-daemon-final`, strip commit `2ad54e7`.

v1 was not designed forward from ambition; it was designed backward from
falsification. Eight observations from sustained use of a comparable system
each deleted a v0 subsystem (§10). What remains is small on purpose:

> **braind is an agentic search sidecar for any agent, shared across
> agents.** A brain is a directory. Knowledge is immutable and searched.
> State is exact and queried. **The vector space finds; the source
> answers.** One thin daemon serves the host; sessions attach partitions to
> compose their search space. Sessions are fresh. Lifecycle is selection.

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
6. **The vector space finds; the source answers.** The embedding index is
   a semantic projection of two backing sources — a flat text corpus and
   SQL rows — and every hit is a typed pointer back into one of them.
   Corpus snippets are inlined in the index because the text *is* the
   payload; SQL is never inlined because its payload is live — what the
   index holds for SQL is a **descriptor** (what a table holds, how to ask
   it), and the daemon backfills the live answer at read time. Reads and
   writes to either source never pass through an embedding. The code that
   talks to a source is a **bridge** (§9); the descriptor that says which
   bridge and with what pre-configured access is a **driver**, and drivers
   are data.
7. **Routing is decided once, by a role.** What goes to knowledge, what
   goes to the ledger, and what a plan's exact-state schema looks like is
   declared by the architect in `/scheme` or fixed by the data standards
   (§8.4) — never chosen per write by whichever agent is holding the pen.

## 2. Storage layout

```
~/.braind/
  config.toml                # model pin, device, port, defaults (small)
  braind.lock                # flock: exactly one daemon per host
  token                      # bearer token, 0600, generated on first start
  catalog.sqlite             # global index of partitions — derived, rebuildable
  brains/
    <path>/                  # ONE BRAIN PARTITION — self-contained, portable
      state.sqlite           # exact plane: manifest, ledger, collections, feedback, derived indexes
      knowledge.lance/       # semantic plane: lancedb db dir
        records.lance/       #   one row per record VERSION (immutable append)
        chunks.lance/        #   one row per embedded chunk (the retrieval unit)
        state_index.lance/   #   projections of SQL rows into the vector space
      <child>/               # a partition may be an INTERIOR NODE (skills/rust under skills)
```

A partition is **portable by copy** (`cp -r`, rsync, git-lfs) and
**droppable by rm**; the catalog notices on rescan. `.braind/brain.toml`
in a repo maps cwd → brain name for auto-attach (kept from v0).

**Names are hierarchical paths.** A brain name is `/`-separated segments,
each in the v0 charset (`[a-z0-9][a-z0-9_-]*`, ≤ 64 chars); the path maps
straight onto nested directories under `brains/`. Any directory holding a
`state.sqlite` is a partition, and the recursive rescan continues into its
children (skipping only `knowledge.lance/`), so **a partition may be an
interior node**: `skills` is a brain *and* the parent of `skills/rust`;
`plan/foo` can hold the sub-bundle `plan/foo/research`. Refs stay
unambiguous because `:` is not a name character — `plan/foo:01ARZ…` parses
today. Topics already use the same `/` hierarchy with ancestor expansion;
it is one convention for both.

**Origin and the canonical name.** Every manifest records its `origin_user`
and `origin_host`. A partition's **canonical (global) name** is
`<user>/<host>/<local path>`; **local addressing omits the prefix** and
resolves to this host, so nobody types `czakian/onyx/skills` to reach their
own skills. This is the pub/sub structure for the (out-of-scope) cross-host
sync: importing a remote partition is copying its directory under
`<user>/<host>/` and rescanning — the flow the catalog already supports —
and Lance is rebuilt under the receiving host's model pin, which dissolves
the model-pin problem across hosts. An imported partition's path is
therefore already its canonical name (never prefixed twice), and a local
name keeps at most six segments so its canonical form fits the
eight-segment limit. **Persist canonical, present local:** references a
record stores (`record` evidence, links) carry the canonical name, so a
copy stays correct on the receiving host; pointers handed to an agent use
the local name. **Attach accepts a prefix** (`attach
plan/`, `attach skills/`, `attach czakian/onyx/`): every partition under it
joins the session — the subscription primitive.

**Reserved namespaces:**

| name | role |
|---|---|
| `skills` | the utility brain: repeatable actions as `kind: skill` records (scripts verbatim), organized inside by topics/tags; `skills/<domain>` sub-brains exist only where a domain earns one (`skills/braind` holds braind's own operating procedures — see §8.1). `/discover` attaches `skills/` by default: a utility brain has no topic to match against |
| `plan/<name>` | a plan bundle (§8.6): ledger + collections + its own vector space; ephemeral, cleaned up on completion. Under the origin prefix like everything else but **exempt from sync** |
| project brains | one per repo, mapped by `.braind/brain.toml` |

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
| `forget` | append a version with `tombstone = true` (reason required) and no body; history stays. `hard: true` erases the content at once (§8) |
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
physically drop shadowed versions, tombstoned entities, and
distilled-away learned records. Run by hand or a cron one-shot; it is not
implemented yet, and the system is correct without it, just fatter.

**Table maintenance** is separate and keeps every row. Each Lance write
adds a fragment and a table version, and a delete only marks rows, so
maintenance compacts `records`, `chunks` and `state_index` (rewriting any
fragment with deletions), prunes every table version but the latest, and
moves the `lance_version` stamp with them. It runs under the brain's write
lock, with reads of that brain held off while files are removed: after a
hard forget, at open once any table passes 128 fragments, and on demand
with `braind maintain (<brain>... | --all)` while the daemon is stopped.
At open it starts after the brain's handle is published, so a long backlog
delays that brain and no other.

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

**`records`** — one row per version; only a hard forget deletes rows:

| column | type | notes |
|---|---|---|
| entity_id | string | ULID, stable |
| version_id | string | ULID, unique per write (not the order key) |
| rev | int64 | per-entity revision counter — **the order key**: newest-wins = max(rev) |
| created_at | timestamp | version write time (windowing key) |
| kind | string | closed vocab (fact, procedure, insight, decision, metric, episode, source, skill, persona, **view**) — `view` is a SQL descriptor (§8.3): body describes the data in prose (that is what embeds); the typed `query` column carries the `SELECT` it runs |
| tier | string | `seed` \| `learned` |
| title | string | dup-gated against *current* versions at learn |
| body | string | markdown |
| topics | list\<string\> | |
| tags | list\<string\> | |
| confidence | float32 | clamped [0,1] |
| needs_evidence | bool | |
| evidence | string | JSON array (v0 shape) plus the **`record`** evidence type: a pointer to a record or a chunk range (`brain:entity#12-40`) — how a chapter summary is grounded in its snippets and a book summary in its chapter summaries. Record evidence must **resolve** (entity exists, range in bounds) or the learn refuses |
| links | string | JSON array; refs are brain-qualified `brain:entity_id` |
| origin | string | JSON: host, session, actor |
| tombstone | bool | tombstone versions retire the entity |
| reason | string | why this version exists (required for revisions/tombstones) |
| query | string (nullable) | `view` records only: JSON `{brain, sql, params}` — one `SELECT` with positional params (exactly the shape `braind:query` takes, so the echoed query reruns verbatim) against a named partition, its brain persisted **canonically** (§2). Every other kind stores null |

**`chunks`** — one row per embedded chunk of a **current** version (the
retrieval unit; the chunker is structure-aware with breadcrumbs — ~300 tok
at most as priced by `TokenCounter`, zero overlap, each chunk's text a
verbatim slice of the body with its heading line kept). A record body is
chunked by one rule wherever it is chunked (`brain_core::chunk::chunk_body`):
`source` bodies, and bodies priced over that bound, go through the chunker;
anything else is one headingless chunk; there is always at least one.
Revision writes delete the prior version's rows; tombstones delete the
entity's rows:

| column | type | notes |
|---|---|---|
| version_id, entity_id | string | join keys (entity denormalized) |
| chunk_index | int32 | the position index: a chunk is addressable as `brain:entity#<chunk_index>`, ranges as `#a-b`; neighbors are `chunk_index ± n` of the same version (§8.5) |
| breadcrumb, text | string | breadcrumb = markdown heading path (the section key for `outline`/`section`); text is **inlined** — the corpus payload |
| dense | fixed_size_list\<float32, DIM\> | ANN-indexable |
| colbert | binary | f16 rows × colbert_dim (halves footprint; MaxSim loss negligible) |
| colbert_tokens | int32 | row count of the matrix |
| created_at, tier, kind | (denorm) | predicate pushdown for window/pin/filter |
| topics, tags | list\<string\> (denorm) | filter pushdown |
| confidence | float32 (denorm) | pushes `filter.min_confidence` into candidate selection — sound because confidence only changes via revision, so it is version-static |

**`state_index`** — projections of SQL rows (§6): ledger items and any
collection field declared `project`; one row per source row, the old row
deleted whenever the projected text re-embeds:

| column | type | notes |
|---|---|---|
| row_ref | string | `<collection>:<key>` back-reference (`items:<id>`, `decisions:<key>`) — **the row answers**; built P4 as `item_ref`, generalized in P5 |
| text | string | the projected text (stable fields only) — a *finder*, never read as the payload |
| dense / colbert / colbert_tokens | as chunks | |
| description_hash | string | re-embed only when the description changes; envelope assembly cross-checks it as a residual staleness guard |
| embedded_at | timestamp | |

**A chunk without a dense vector is stored, not lost.** When the dense
embedder fails at write time the chunk row lands with a null `dense`, which
stage-1 search cannot find; `learn` then reports `search: "deferred"` with
`unembedded_chunks`. Those rows are re-embedded at brain open and before the
next write to the brain (revision, new record, pin, or ledger write), under
the write lock. A revision whose chunks cannot all be embedded is refused,
with nothing published, while the current version is still searchable.

**Point-in-time search** (`think {as_of}`) scores a version that is still
current by its stored chunk vectors and embeds only what has none —
superseded and tombstoned versions, and deferred chunks. A text that cannot
be embedded drops out of the ranking without failing the search.

**Knowledge format stamp.** The manifest carries `knowledge_format`
(this build: 5 — nullable matrices, `row_ref`, ancestor-expanded topics,
`record` evidence + link targets persisted under canonical brain names,
and the records `query` column), covering what column shapes cannot: the semantics of what is
stored. `heal` refuses a stale stamp at open (`KnowledgeSchemaBehind`; the
rebuild path is `braind reembed`), and `Knowledge::open_or_create` refuses
tables whose columns predate this build. Pre-launch there is no in-place
migration of the Lance tables.

**Index format stamp.** The derived indexes (shadow, link_index,
topic_index) carry their own manifest stamp, `index_format`, bumped
whenever their derivation from a version changes (v2: `cites` edges,
links keyed by record; v3: a chunk-range citation keeps its cited span,
so a snippet's backlinks put the citations covering it first — the
state schema's v2 → v3 migration recreates the derived table and clears
the stamp, and heal rebuilds it). Unlike the knowledge format, a stale index stamp
is never refused: the indexes are rebuildable, so `heal` rebuilds them
from the records scan — the `lance_version` stamp alone cannot tell an
index built by an older derivation from a current one.

Search mode: **flat scan** until a partition exceeds ~50k chunks (v0's §4
stance held: exact brute force is design-conformant at this scale), then a
Lance IVF index built by `braind index`. Embedding failure isolation
carries over: batch → per-text retry → empty vector + warn; an
unembeddable record must never brick a brain (empty-dense chunks are
skipped in stage 1, exactly as v0).

## 6. state.sqlite schemas (exact plane)

`PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;` — one schema for every
brain; a plan brain simply *uses* the ledger heavily.

```sql
-- Self-description: the partition is the truth the catalog scans.
CREATE TABLE manifest (
  key   TEXT PRIMARY KEY,          -- schema_version, brain (local path), description,
  value TEXT NOT NULL              -- origin_user, origin_host (canonical name = origin + path),
);                                 -- parent, model, model_revision, model_dim,
                                   -- pinned (0|1), default_window_days,
                                   -- created_at, lance_version (shadow freshness),
                                   -- knowledge_format, index_format
                                   -- (scope retired: the namespace is the first path segment)

-- THE LEDGER: exact operational state. item_type is a short free slug
-- ('phase', 'bug', 'task', 'decision', 'escalation', ...); status is CLOSED.
CREATE TABLE items (
  id          INTEGER PRIMARY KEY,
  item_type   TEXT NOT NULL,
  title       TEXT NOT NULL,
  description TEXT NOT NULL DEFAULT '',   -- embedded, with the title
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

-- COLLECTIONS: exact state that is not a task (decision registers,
-- environment facts, test matrices, contact tables). Schema is DECLARED
-- up front (repeatable queries need a schema that does not drift), by the
-- architect in /scheme or by /create-brain. Documents are JSON; declared
-- fields are indexed via SQLite's JSON functions; fields marked `project`
-- are concatenated into the state_index projection so search can FIND a
-- document — everything else is reachable only by exact query. Items are
-- the first collection in spirit; when collections exist, `items.data`
-- shrinks to one-off annotations and anything queried repeatedly moves.
CREATE TABLE collections (
  name        TEXT PRIMARY KEY,           -- slug
  schema      TEXT NOT NULL,              -- JSON: fields {name, type, indexed, project}
  description TEXT NOT NULL DEFAULT '',   -- embedded via the auto-generated view descriptor
  created_at  TEXT NOT NULL
);
CREATE TABLE documents (
  collection  TEXT NOT NULL REFERENCES collections(name),
  key         TEXT NOT NULL,
  body        TEXT NOT NULL,              -- JSON, validated against the declared schema
  created_at  TEXT NOT NULL,
  updated_at  TEXT NOT NULL,
  PRIMARY KEY (collection, key)
);
-- Declared-indexed fields get expression indexes at declare time:
--   CREATE INDEX ... ON documents (collection, json_extract(body, '$.<field>'))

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
  span_start  INTEGER NOT NULL DEFAULT -1, -- a chunk-range citation's span
  span_end    INTEGER NOT NULL DEFAULT -1, -- (-1/-1 for every other edge)
  PRIMARY KEY (from_entity, rel, to_ref, span_start, span_end)
);
```

**Ledger frontier query** (what the orchestrator's ready-set becomes):

```sql
SELECT i.* FROM items i WHERE i.status = 'open'
AND NOT EXISTS (SELECT 1 FROM item_deps d JOIN items r ON r.id = d.requires_id
                WHERE d.item_id = i.id AND r.status <> 'done')
ORDER BY i.priority DESC, i.id;
```

**Projection contract:** an item's stable fields — its title, then its
description when there is one — are embedded into `state_index` (with the
`items:<id>` back-reference) on create and whenever either changes
(hash-gated), so an item added with a title alone is still findable.
Volatile fields — status, priority, assignee, data — are **never embedded**, so a status flip costs zero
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

**Reading the exact plane.** Two surfaces, both typed pointers into these
tables: `plan` and `state` for the closed-vocabulary verbs (writes go ONLY
here, so status vocabulary, the event log, and compare-and-swap keep
holding), and `query` — **`SELECT` only**, against one named partition,
enforced by a read-only connection plus SQLite's authorizer (never by
string inspection), with a statement timeout (checked by the progress
handler and between rows), and bounds on what one instruction can do,
since the progress handler cannot interrupt a single function call: a cap
on any string or blob a query may build (1 MiB), LIKE/GLOB patterns of at
most 128 bytes (matching costs input × pattern), and the built-ins whose
cost multiplies their argument sizes refused outright (`instr`,
`replace`, `trim`/`ltrim`/`rtrim`, `unhex`, `json_patch`; measured at
seconds to minutes per call at the value cap). A result is capped by rows,
by columns (64), and by total cell bytes (4 MiB). `query` is the
most repeatable query surface there is and agents are fluent in it, so it
is open to every agent; it is safe by construction, not by gating. It is
also what a `view` descriptor's `query` field runs through (§8.3). Freer
SQL writes are a separate, later decision; v1 starts closed.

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
  name         TEXT PRIMARY KEY,         -- local hierarchical path (skills/rust, plan/foo)
  path         TEXT NOT NULL,
  description  TEXT NOT NULL DEFAULT '',
  origin_user  TEXT NOT NULL,            -- canonical name = origin_user/origin_host/name
  origin_host  TEXT NOT NULL,
  parent       TEXT,                     -- the interior node above, if any
  pinned       INTEGER NOT NULL DEFAULT 0,
  model        TEXT NOT NULL,
  model_dim    INTEGER NOT NULL,
  record_count INTEGER NOT NULL DEFAULT 0,
  item_count   INTEGER NOT NULL DEFAULT 0,
  last_scan_at TEXT NOT NULL
);
CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);  -- last_full_scan, schema_version
```

Strictly an index over every `state.sqlite` found by the **recursive** walk
of `brains/` (descending through interior-node partitions, never into
`knowledge.lance/`). `rescan` rebuilds it from scratch; dropping a partition
directory and rescanning *is* the delete flow; copying one in and rescanning
*is* the import flow; prefix attach and `discover` read it. Semantic
`discover` (§8.2) embeds the `description` column on the fly — a few
hundred descriptions embed instantly, so no description vectors are stored.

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

**Three layers: nine user-facing skills, eleven wire tools, bridges.**

The user-facing layer is what a person invokes; the wire layer is what an
agent calls; bridges (§9) are how the daemon reaches a backing source.
`think` is deliberately **not** a user command: a sidecar searches without
being told to — agents call the tool directly, guided by the ambient plugin
instructions.

### 8.1 The nine user-facing skills

Each is a plugin skill (`SKILL.md`) that carries the **invariant
contract** — what the command is for, which tools it may call, what it must
confirm with the user. The **current best procedure** behind it is *not*
frozen in the plugin: it is a seed record in `skills/braind` (kind `skill`)
that the skill tells the agent to `think` for. Procedures therefore improve
the way every other skill does — the agent relearns them as it finds better
ways, and the improvement is shared with every agent on the host rather
than stuck in one plugin checkout. The plugin ships the seed records and
imports them on first run. Self-test: if an agent can `think skills/braind`
and get back a correct procedure for creating a brain, the system is
describing itself.

| skill | what it does | drives |
|---|---|---|
| `/create-brain` | the **ingestion blueprint**: classify the source (research topic · existing corpus · raw text); `discover` overlap and propose spreading material into existing brains where topics fit better; agree an ingestion plan with the user; execute under **strict** data standards (§8.4), producing source records plus a summary layer grounded by `record` evidence (§8.5) | discover, attach `{create}`, learn `{strict}`, think (follow) |
| `/create-skill` | a repeatable action into `skills` — `think skills/` first so an existing procedure is *relearned*, not duplicated; default target `skills`, an existing `skills/<domain>` when the procedure clearly belongs to it, a new domain brain only when asked or when the general bag visibly clusters (offer the move: learn into the new home + forget in the old) | think, learn `{kind: skill}`, relearn |
| `/attach` `/detach` | compose or shrink the session's search space; names or prefixes (`plan/`, `skills/`) | attach, detach |
| `/learn` | cache hard-won learnings and research for the next fresh session so nothing is re-derived; applies the routing test (§8.4) | learn |
| `/relearn` | correct what was learned — missed something, hallucinated, reality changed; revision with a reason, or an outcome report | relearn |
| `/forget` | information that is provably false and not redeemable — remove it so no later agent is confused | forget |
| `/discover` | look at the registry, rank partitions **semantically** against the query or the cwd context, suggest, and auto-attach the relevant ones (threshold, user-confirmed) so no other agent's insight is missed; always attaches `skills/` | discover, attach |
| `/scheme` | build a plan bundle under `plan/<name>` with the **architect** role: the ledger is the status/state bus, `think` over the bundle is the scratch pad; the architect **declares the exact-state schema** (item types, `data` fields, collections) so executors fill a schema and never invent one; completion **distills** (project learnings → project brain, repeatable processes → `skills`) and then **deletes** the bundle (§8.6) | attach `{create}`, state `{declare}`, plan, learn, think, delete |

Each skill also answers to its conversational spellings — `/learned`,
`/learning`, `/forgot`, `/attaching`, `/created-brain`, … — generated as
user-only copies of its contract (`disable-model-invocation`), so the
model's skill listing stays the nine.

### 8.2 The eleven wire tools

Deliberately few and rich: every tool schema rides in every session's
context, so sub-operations live in args (closed vocabularies, unknown ops
refused loudly) rather than in tool count. **The schema is derived from
the handler's args struct** (one registry; each verb a module): what the
agent sees in `tools/list` and what the handler accepts cannot drift, and
an unknown key is refused by the same `deny_unknown_fields` that made it
absent from the schema. **Every result is a typed
pointer** into a backing source: `brain:entity_id` (record),
`brain:entity#12` / `#12-40` (chunk, range), `brain:items:<id>` (ledger
row), `brain:<collection>:<key>` (document). Each carries a `follow` hint
naming the source-native next step, so the agent never guesses whether a
hit is a paragraph or a row.

*Knowledge plane:*

| tool | shape | semantics |
|---|---|---|
| `braind:think` | **search** `{query?, where?, brains?, n?, filter?: {kind, topics, tags, min_confidence, window}, budget_tokens?, offset?, focus?}` · **follow** `{ref, view?, before?, after?, budget_tokens?, offset?}` | one verb, two modes. *Search* is the **unified query surface** (§8.3): `query` alone ranks semantically over the merged space (records + projected rows); `where` alone is an exact query over the ledger/collections with no embedding involved; both together intersect — the filter narrows the SQL side before it joins the candidate pool, the text ranks it. Every envelope says which index answered it. A page ends at `n` or at `budget_tokens`; with no budget given it is sized to hold `n` ordinary results (never below 4096). `truncated` says more matched, and `next_offset` pages on; `truncated` without `next_offset` means the rest lies outside the candidate pool, so narrow the query or filter. `where` is `{collection?, filters?, ready?}` and selects rows only (§8.3). Envelopes for `view` hits (`source: view`) carry the query and a live **`result`** backfilled at assembly. *Follow* is progressive disclosure of one pointer, dispatched on its type — and for a record on its kind: `result` (default) · `record` · `evidence` · `chain` · `backlinks` for view records; `record` · `evidence` · `chain` · `backlinks` for records; **`outline`** (breadcrumb tree with chunk ranges and token counts, no bodies) · **`context`** (the chunk ± `before`/`after` neighbors in document order) · **`section`** (every chunk under one breadcrumb, cursor-paged) for chunks (§8.5); `row` for ledger rows and documents (live). Every follow reports its token `cost` (the content returned, not the fixed header fields) and stops at the budget (default 2048). A `record` body over budget comes back as a prefix with `truncated: true` and `next`, the exact chunk range that continues it (none for a forgotten or `view` record: raise the budget); its `links` and `evidence` take at most half, `citations_next_offset` resuming them in `evidence`. `evidence`, `chain` and `backlinks` page by `offset` → `next_offset`. A `row` over budget cuts long fields and shortens lists, and `offset` pages its longest field. `record` and `evidence` carry the current revision's `reason` (and a `forgotten` marker with reason, time and writer on a tombstone); each `chain` entry, oldest first, carries `title`, `reason` and `origin`. What cites a record is looked up in its own brain and in `brains` (default: attached) |
| `braind:learn` | `{brain?, title, body, kind, topics?, tags?, evidence?, links?, confidence?, tier?, strict?, query?}` | version 1 of a new entity; title dup-gated against current versions (the refusal names the holder as `(ref: …)`, so a caller relearns it without searching); `brain` defaults to the session's write target and **refuses** when neither is set. Enforces the data standards (§8.4): body cap for non-source kinds, `record` evidence must resolve, `strict` turns the evidence-contract flag into a refusal. `kind: view` requires `query` (`{brain?, sql, params?}`), every other kind refuses one, and the query must run when learned; stored canonically (§8.3). Replies `{ref, rev, version_id, search: indexed \| deferred, unembedded_chunks, needs_evidence}` (§5, §8.4); `interactive_ok` on evidence is server-set, so a client's value is stored as false |
| `braind:relearn` | `{ref, changes?, reason?, outcome?}` | `changes` + `reason` appends a revision (newest wins — no patch/supersede split); `outcome` alone (`used` \| `misleading` \| `stale`) appends a feedback event; both at once is refused. A revision inherits the current version's evidence, which must PARSE — a malformed stored blob refuses (`changes.evidence` is the repair path), never launders into "no evidence". A revision replies `{ref, rev, search, unembedded_chunks, needs_evidence}` and is refused, retryably, if it cannot be embedded and the current version is searchable (§5). Feedback given through a migrated alias is filed under the record's own id, with `reason` as its note |
| `braind:forget` | `{ref, reason, hard?}` | appends a tombstone version. A soft forget keeps the history, and its tombstone carries no body (the `record` view reads it from the last live version). `hard` erases the content before replying (§8, *hard forget*). `hard` on an already-tombstoned entity erases what remains and reports `already_tombstoned`; a soft forget on one refuses. The reply lists what cites the record (`cited_by`, up to 50 of `cited_by_total`) across its brain and the attached ones (`searched`); an attached brain that cannot be opened does not refuse the forget and is named in `unsearched` |

*Partition plane:*

| tool | shape | semantics |
|---|---|---|
| `braind:attach` | `{brains?, cwd?, auto?, window?, create?, write?, description?}` | bind partitions **or prefixes** to this MCP session, composing its merged search space; per-brain `window` override; `create: true` creates-then-attaches a named missing brain (stamping origin and `description` — what discover ranks it by); `write` names the session's default `learn` target, validated against the prospective union of prior + new attachments BEFORE anything is opened or created (a refusal leaves the session untouched); attachments and the write target land in ONE session update, and the auto-attach cwd default is decided under that same lock so it can never clobber a concurrent explicit choice. Refuses a partition whose model pin differs from the host's (fix: `braind reembed <brain>`) |
| `braind:detach` | `{brains}` | unbind names or prefixes from the session |
| `braind:discover` | `{query?, cwd?, rescan?, attach?}` | the catalog verb: list partitions with manifest detail (description, origin, model, counts, pinned). Record and item counts are read from each partition as it is listed; one that cannot be opened reports the counts of the last catalog scan, dated by `counts_as_of`. With `query` (or `cwd` context — the project brain its `.braind/brain.toml` maps to, the directory's name, the opening of its README) partitions are **ranked semantically**: each one's name (read as words) plus description is embedded on the fly and scored by cosine against the query, highest first (`score`, `ranked_by`). `attach: <threshold>` (a cosine in [0, 1]) attaches those at or above it, the cwd-mapped brain (`mapped`), and the `skills/` subscription (`always`) through the ordinary attach path — the `/discover` playbook confirms with the user first. Ranking without attach degrades to the plain listing plus `ranking_error` if the embedder is down; with attach it refuses. `rescan` rebuilds the catalog from the recursive walk. Open item: a per-candidate probe `think` as a second signal if descriptions prove too thin |
| `braind:delete` | `{brain, confirm: "<brain name>"}` | retire a partition: daemon drains sessions, closes handles, removes the directory (an interior node's children survive), updates the catalog; refuses without the echoed confirm |

*Exact plane:*

| tool | shape | semantics |
|---|---|---|
| `braind:plan` | `{brain, op, ...}` with `op ∈ add \| update \| get \| list \| link` | the ledger, one verb: `add {item_type, title, description?, priority?, requires?, data?}`; `update {id, status?, title?, description?, priority?, data?, add_refs?: [{type, ref}], note?, expect_status?}` (a status change or a note appends an event, description change re-projects, refs wire commits/records/files to the task); `list {item_type?, status?, ready?}` (`ready` runs the frontier query); `get {id, related?, brains?}` (row + deps + refs + the newest 20 events, with `events_truncated` and `events_total` when there are more — **the dispatch contract**: an assignment is `brain` + id, fetched exact — plus `related`: one semantic hop using the title and description as the query, so the records near a task arrive without the agent composing anything, §8.3); `link {id, requires}` (refuses cycles). The docket ops `claim \| release \| propose \| accept \| reject` take `note?` too, stored on the transition's event. Each argument is accepted only by the ops that consume it and refused elsewhere. An edit claim holds its worktree, and every claim one of its agent's slots, while in progress, blocked within its lease, or awaiting review. The ledger's first `add` generates its view descriptor |
| `braind:state` | `{brain, op, collection?, ...}` with `op ∈ declare \| put \| get \| delete \| list \| collections` (a closed enum in the schema) | collections (§6): `declare {schema, description}` creates the collection and its indexes and generates its `view` descriptor (§8.3); `put {key, body}` validates against the schema and re-projects declared `project` fields under the brain's write lock (`projection: current \| deferred \| none`); `get` / `delete {key}` (delete drops the projection); `list {where?, limit?}` filtered on declared fields with the closed op vocabulary, `truncated` when more exist; `collections` lists every collection with its schema and count. Unknown fields, ops, undeclared filter fields, and filter values of the wrong type refuse |
| `braind:query` | `{brain, sql, params?, limit?}` | read-only `SELECT` against one partition's `state.sqlite` (§6): authorizer-enforced, 2 s timeout, 1 MiB value cap, 128-byte LIKE/GLOB patterns, superlinear built-ins refused, 64 columns, 4 MiB result, row cap (default 100, max 1000), run off the async workers; returns `{columns, rows, truncated}`. The exact interface a `view` descriptor points the agent at |

Export/import are **not tools**: a partition is a directory, so `cp`/rsync
is the transport and `discover {rescan}` is the registration. The
repo-safe markdown/JSONL interchange survives as the git-facing seed
format, read by a `braind corpus import` CLI subcommand that runs as an
ordinary MCP client of the daemon — and, after P6, as the first user of
the ingestion blueprint (source records + summary layer, not just
chunk-and-embed). Humans can open `state.sqlite` with the `sqlite3` CLI
freely; agents go through the typed surface.

### 8.3 The unified query surface and view descriptors

The agent states what it wants in either vocabulary or both; **the daemon
owns the translation**. Where translation is not mechanical, the schema
was declared by the architect so there is nothing to translate.

- **Text only** — semantic records, view descriptors and projected rows,
  live rows and live query results answering.
- **`where` only** — an exact query; results come back in the same
  envelope shape (`answered_by: exact`), newest first; no embedding is
  computed.
- **Both** — "open items about the wire format" is `query: "wire format"`
  with `where: {filters: [{field: status, op: eq, value: open}]}`: the
  selection is pushed into the projection search as a prefilter (rows
  outside it can never take a top-K slot), the text ranks what it
  selected, one call.

`where` is `{collection?, filters?, ready?}`: the ledger (`items`, the
default — fields `id`, `item_type`, `title`, `status`, `priority`,
`created_at`, `updated_at`; `ready` is the derived frontier) or a declared
collection (its declared fields), with the same closed op vocabulary as
`state list`. A collection filter's value must have the field's declared
type, and `contains` applies to `string` and `text` fields only; anything
else refuses, naming the field and the expected type. `where` alone pages through every match (each partition
contributes the rows the page can reach, no cap). With a query, the whole
selection is ranked: up to 1,000 rows ride the projection search as an
`IN` prefilter, a larger selection is ranked by a full scan of the
projections filtered to it — never cut to a subset before ranking. A `where` selects **rows only**: records cannot satisfy a
row filter, exactly as rows cannot satisfy a record filter, so `where`
alongside `kind`/`topics`/`tags`/`min_confidence`/`window` refuses. A
collection declared in some attached brains is searched in those; one
declared in none refuses. Rows without projected text cannot be ranked by
text — `where` alone lists them.

**Crossing back from exact to semantic is pointers, not queries.** An item
already carries refs to records, so `plan get` returns the knowledge
grounding it, and its `related` block is one semantic hop. A record
envelope, symmetrically, lists the ledger items and records that cite it
as leads — the link index and `item_refs` between them hold all three edge
directions (row → record via `item_refs`; record → chunk range via
`record` evidence; record → row via `record` evidence on a row ref).
`plan update add_refs` stores a `record` ref that names a record or chunk
under the cited brain's canonical name and resolved entity id, as
citations are stored, and refuses one that is not a pointer. An envelope
caps these leads at five: citations covering the hit chunk first, then
items and records in turn. `think {ref, view: "backlinks"}` pages the full
set. Only the searched (or, on a follow, named or attached) partitions are
consulted. A follow or a forget depends on the record's own brain: an
attached partition that cannot be opened is named in the reply's
`unsearched` (brain and reason) and the rest is answered; a partition
named in `brains` that cannot be opened refuses.

**View descriptors** are how a *question* reaches the vector space
(projections are how a *row* does; both are kept — the envelope's pointer
type tells the agent which it got). A `view` record's prose body embeds;
its `query` runs at assembly, read-only through the same path as
`braind:query`, and the compact result is inlined under the envelope with
a `truncated` flag and the query echoed (brain spelled locally) so the
agent can rerun it wider. Nothing is ever stale because nothing was
stored. The preview is bounded per envelope — 10 rows, 8 KiB, text cells
cut at 240 characters (`clipped`), 500 ms — because several views can
assemble on one page; following the view (`result`, its default) reads up
to 100 rows under the follow budget, and `braind:query` is the full
surface. The query names its partition (default: the view's own) and runs
there **whether or not it is attached**: the access was configured when
the view was learned (§9's driver model). `learn {kind: view}` requires a
`query` (params at most 32 scalars and 4 KiB in all — every envelope
echoes them, and the envelope's cost counts the whole echoed query), every
other kind refuses one, and the query must actually run at learn and at
every relearn — a body-only revision re-checks the inherited query, with
`changes.query` as the repair path — so a descriptor that never reads is
refused, not discovered broken at think. A view whose partition is later deleted, or
whose schema moved on, still assembles, with an `error` instead of a
`result`. `state declare` and plan creation (a ledger's **first** item)
**auto-generate** a descriptor — seed tier (windows never age it out),
tagged `descriptor`, titled `ledger of <brain>` / `<collection> collection
of <brain>`, its body naming the brain, the tables and the next verbs, its
query listing the work active-first or the documents newest-first — so
"/think what is the state of plan/foo" works on day one. Generation happens
once, under the writing call's lock, and never fails that call (the
outcome is reported as `descriptor: created | exists | failed`); a
generated descriptor is an ordinary record, so forgetting it is final. The
architect adds hand-written views for the plan's important questions —
the repeatable-query part.

`plan get` carries **`related`**: one semantic hop with the item's title
and description as the query, over the session's merged space (default),
an explicit `brains` list, or — for a dispatched agent's fresh session
with nothing attached — the plan's own brain; up to five compact pointers
(`ref` — a record for knowledge, the pointer itself for rows and views —
`source`, `brain`, `title`, `score`), the item itself excluded,
`related: false` to skip. Only the pointers return, so no text budget
applies: a long item description never crowds them out. An unavailable
search is reported as
`related: {error}`, never a failed exact read: the dispatch contract
holds when the embedder does not.

### 8.4 Data standards and routing

Vector stores and ledgers each fail *quietly* when they hold the wrong
thing. The routing test, repeated in the tool descriptions every session:

| if the thing is… | it goes to… | because |
|---|---|---|
| a claim you would cite later, true until corrected | knowledge, via `learn` | newest-wins revision and evidence are what claims need |
| a value that must be exact and will change | the ledger or a collection | status, owner, counts, dates cannot tolerate approximate recall |
| a body of source text | a `source` record, chunked | navigation needs positions, not a summary |

The daemon enforces the mechanical edge of this — loud refusals, as
everywhere:

- **Body cap** for non-`source` kinds (600 tokens — two chunks' worth):
  learned records stay paragraph-sized. Long material is ingested as a
  source and summarized, never pasted into a fact. This also stops state
  being smuggled into facts; closed status vocabularies stop facts being
  smuggled into state.
- **Evidence contracts** exist per kind and by default *flag*
  (`needs_evidence`) and cap the stored confidence at 0.5 — `learn`,
  `relearn` and `bus pin` alike, the seed tier exempt. Adding the evidence
  later clears the flag; the confidence stays until a revision sets it.
  `learn {strict: true}` / `relearn {strict: true}`
  refuse instead; `/create-brain` and `corpus import` always run strict.
  Ordinary session learns keep the flag — an agent may store a hypothesis
  at low confidence. `record` evidence satisfies the contracts of the
  kinds grounded in sources (fact, insight, decision, episode); procedures
  and skills still owe a runnable `command`.
- **Pointers must resolve**: `record` evidence parses as a pointer
  (`brain_core::standards` checks the shape) and the daemon resolves it —
  a live entity, an in-bounds chunk range, an existing row; file evidence
  carries its content hash (`path@sha`, ≥ 6 hex digits). The checks live
  in `brain_core::standards::check`, shared by every write path.
- **Verbatim-overlap warning** (open item, heuristic): a body that is
  mostly a copy of its cited snippets is flagged as "not a synthesis".

What the daemon cannot verify is that the agent read and thought. That
belongs to the blueprint, and the shape enforces it: `think`, then
`context`/`section` reads, then a learn that cites what was read. The
daemon checks the citations are real; an agent that skipped the reading
has nothing valid to cite. Once reads flow through bridges (§9), the
daemon *saw* the follow and can attach the evidence itself — URL and
time, file and hash, chunk range — and a strict learn citing a source the
daemon never served is refusable. Provenance stops being a claim.

### 8.5 Corpus navigation: two indices in one table

The chunks table is both the embedding index and the **positional
index**: `chunk_index` and `breadcrumb` per version. A book is ingested as
a `source` record, split into paragraph-sized snippets; a snippet hit
knows where it sits. The agent navigates without blowing its context:

- **`outline`** first, to size a section before asking for it;
- **`context`** with `before`/`after` to bleed out around a snippet;
- **`section`** to read one heading's chunks, cursor-paged;
- envelopes carry previous/next chunk addresses as leads so a step needs
  no second lookup.

A chunk pointer is either a **focus** (`#12`: one chunk, `before`/`after`
neighbors applied) or an **exact range** (`#12-40`, and `#7-7` for one
chunk: precisely those chunks). Continuations (`next`, `prev`, outline
section refs) are always exact ranges, so following one under any budget
walks forward and can never re-expand neighbors and loop.

The **summary hierarchy** is grounding pointers: a chapter summary
(kind `insight`) with `record` evidence `book#40-88`; a book summary
grounded in the chapter summaries. Descent is following evidence. Ascent
is the link index: every `record` citation is stored as the identity it
resolved to — the entity an alias names, a ledger id's integer spelling —
under the cited partition's **canonical** name (§2), so it still names
the same partition after a copy to another host, and indexed as a `cites`
edge (a chunk-range citation against its record, a row citation against
the row). Explicit `links` persist the same way (their target must name a
brain on this host). Backlinks are looked up under the canonical name and
handed out as local pointers, so a snippet's — or a row's — backlinks
show the summaries that cite it as leads; a chunk-range citation keeps its
span in the index, so the citations **covering** a snippet lead (tightest
first, the span in the note): its chapter summary arrives before the
book summary and before the other chapters'. Citations resolve inside the
writing brain's lock, so a same-brain forget cannot land between the
check and the publish. Every navigation response reports its token cost and honors the
budget, so the agent always knows what a step costs before taking it. A
page always holds at least one chunk, list entry or version, so paging
advances even when one entry alone exceeds the budget.

### 8.6 The `/scheme` lifecycle

1. **Open**: `attach {create}` the bundle `plan/<name>`; the architect
   declares item types, `data` fields, and collections (`state declare`);
   descriptors are auto-generated; hand-written views added for the plan's
   standing questions.
2. **Run**: dispatch by `brain` + item id (the dispatch contract, §6);
   executors fill the declared schema; status and refs flow through `plan`;
   sub-bundles nest (`plan/<name>/<sub>`).
3. **Complete**: **distill** — think the bundle for durable learnings and
   learn them into the project brain, and anything that turned out to be a
   repeatable process into `skills`; then **delete** the bundle. Cleanup
   without distillation throws away the one thing the run was for, so the
   playbook refuses to skip it.


**think pipeline (v1):** encode query (dense + ColBERT, `tokio::join!`) →
per attached brain, Lance search on `chunks.dense` with pushed-down
predicates (window ∪ pinned, kind/topics/tags, min_confidence — all
denormalized on chunks) → union top-K. The pool is measured in distinct
records as well as candidates: it holds the K nearest, plus the nearest
of each further record until K records are in it, and a partition whose
nearest chunks come from few records is searched again without them, so
one large source cannot occupy the pool. A search that had to leave a
record out reports `truncated`. The chunk set contains only current
versions by construction (§5), so obsolete revisions cannot crowd the
pool; the shadow index is applied as a cheap residual filter covering
only the crash window between a `records` append and its chunk delete →
parallel search of `state_index` tables and of view descriptors at the
same pool size (rows are skipped when the query filters on record
vocabulary, §6) →
MaxSim rerank (existing `Reranker`, f16 matrices decoded; an **empty**
matrix — the write path's encoder-failure isolation — is a valid shape
scoring 0, never an abort) →
blend `0.4·z(MaxSim) + 0.3·z(dense) + 0.1·conf + 0.1·recency + 0.1·utility`
under bge-m3, and `0.7·z(MaxSim)` with no dense term under a dense model
whose share has not been measured (utility
now derived from feedback events) → envelope assembly under token budget
with cursor paging and leads from `link_index` + topic neighbors (with
no `budget_tokens`, the budget is sized to hold `n` ordinary results,
never below 4096), each
envelope a typed pointer with a `follow` hint; `view` hits run their
query and inline the bounded result (§8.3). A `where` clause pre-filters
the SQL side before its projections join the pool; `where` without
`query` skips embedding entirely and is an exact query in envelope
clothing. The pipeline lives in the `brain-search` crate (pool, rerank,
blend, assembly, envelope types — the bridges' home); the v0 in-memory
index is gone and the eval harness runs only through the store.

**learn pipeline — ordered so the `records` append is the publication
point:** apply the data standards (§8.4: body cap, evidence resolution,
`strict` contract) → take the brain's in-process write mutex → derive `rev` from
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

A publication runs in its own task, so a request dropped mid-way (a client
that disconnects) cannot stop it between the `records` append and the
`shadow` update; the next holder of the write mutex waits for it before
reading. At open, the `lance_version` stamp is compared with the records
table *before* intents are reconciled: completing one intent stamps the
current version and must not vouch for other versions nothing indexed.

**hard forget** — under the write mutex, in the same detached task: **(1)**
record the intent (`pending_hard_forgets`) → **(2)** publish a tombstone
that keeps only the entity id, kind, tier, reason and timestamps, flagged
`forgotten` in its origin (title, body, topics, tags, links and evidence
empty) → **(3)** delete every other `records` row and every `chunks` row
of the entity → **(4)** compact, retrain the dense index if there is one,
and prune all old table versions → **(5)** delete its feedback,
`link_index`, `topic_index`, pending rows and non-ULID aliases from
state.sqlite, `VACUUM`, and truncate the WAL → **(6)** clear the intent.
Every intent found at open is completed the same way, so a crash finishes
on the next open; a failed publish clears the intent, and a failed removal
keeps it for the next open or `forget {hard: true}`. Every follow of a
forgotten ref, in any view, returns only `{forgotten, tombstoned, kind,
reason, rev, created_at}`, and `as_of` search does not see the entity.
Removal covers the brain directory. It does not reach copies made outside
it (markdown or knowledge-sync exports), or bus events, which name a
record's ref and topic paths.

## 9. Bridges: the device-driver model

The embedding space is a semantic projection of backing sources; the code
that talks to a source is a **bridge**, and the descriptor in the
embedding space that says which bridge to use, against what, with what
pre-configured access, is a **driver**. Drivers are data (records —
learned, relearned, versioned); bridges are a **closed set implemented in
the daemon**, so an unknown bridge in a descriptor is a loud refusal.
Pre-set access lives in the driver: which partition, which query,
read-only. The agent never composes access; it follows a pointer and the
bridge applies the access configured when the driver was learned.

A bridge is one trait with these duties:

| duty | meaning | corpus bridge | row bridge | view bridge |
|---|---|---|---|---|
| **project** | what of this device gets embedded so search can find it | the snippet text (inlined — the payload) | declared fields of the row | the prose description — never the data |
| **follow** | given a pointer and a token budget, fetch the payload source-natively; **side-effect-free by contract** | `context` / `section` / `outline` / record / chain | the live row | the query's result set |
| **backfill** | what to inline at page assembly | nothing (already inline) | live status fields | the bounded query result |
| **reconcile** | how the projection catches up with the device, by hash | shadow + chunk set (§8 learn pipeline) | `state_index` vs live text (built P4) | descriptor is a record — ordinary |
| **act** | change the world; optional per bridge, gated per driver, confirmable in the playbook | — | `plan` / `state` writes | — |
| **credential** | referenced by label, resolved from daemon config or a keyring — **never stored** in a descriptor (descriptors export and sync) | — | — | — |

`think`'s follow mode is a single `follow` dispatching on pointer type, so
new peripherals are new bridges, not new verbs. The write side reads the
same way: a learn or a plan write is "hand this to the bridge whose device
it belongs to."

**Scope, decided:** v1 ships **three internal bridges** — corpus, row,
view — and defines the trait against them, with `act` and `credential` in
the trait so the shape is right, unused. **No external bridge lands until
those three have settled.** The obvious next set, in order of pull:

- *file / url / notebook* — the existing evidence types are pointers to
  devices with no bridge yet; re-grounding is a file bridge whose `follow`
  reads and verifies the hash.
- *cloud services* (S3, SQS, …) — the daemon is already the one trusted
  process per host, the natural place for credentials and policy. An SQS
  driver in `plan/foo` is a cross-host bus for that plan with no new
  machinery: an agent elsewhere attaches the bundle, finds the driver,
  follows it. `follow` must not consume; receiving is an `act`.
- *browser, search engine, physical peripherals* — devices that already
  speak MCP get a thin adapter bridge that delegates to their server; the
  daemon adds only the driver index, access policy, and the evidence
  trail. At that point the boundary between memory and tools dissolves
  usefully: the agent thinks, and the descriptor for the right device
  surfaces next to the knowledge it already has.

## 10. Removed, and why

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

## 11. Build strategy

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
   *P1–P4 landed (`912086b` … `6597fae`, eleven Codex review rounds
   folded). The 2026-09-07 refinement re-plans what follows:*
5. **P5 — refinement** (the surface this revision specifies; before
   migration, because the migrator writes through it and should be
   written once), in dependency order:
   1. hierarchical names + origin in the manifest, recursive catalog
      walk with interior nodes, prefix attach/detach, `scope` retired;
   2. `row_ref` generalization of `state_index`; collections
      (`collections`/`documents` tables, declare-time indexes, projected
      fields) and the `state` verb; the `query` verb (read-only
      connection + authorizer, timeout, row cap);
   3. the `view` kind with `query`, auto-generated descriptors on plan
      creation and `state declare`, backfill at assembly; `where` in
      think (exact-only and intersect modes); `plan get {related}`
      *(landed: the view bridge is the third of §9's three)*;
   4. the bridge trait over the three internal bridges, with `follow`
      dispatching on pointer type; typed pointers + `follow` hints on
      envelopes; `outline`/`context`/`section`/`row` views; prev/next
      leads; chunk-range addressing;
   5. data standards: body cap, `record` evidence type with resolution,
      `strict` learn, file-hash requirement; verbatim-overlap warning if
      cheap;
   6. semantic `discover` over descriptions with `attach` threshold
      *(landed)*.
   Evals grow two gated sets: **navigation** (a detail question must land
   in the right chapter via snippet → context → summary) and **routing**
   (mixed questions must each be answered from the right plane). The
   frozen retrieval floor holds throughout. *(Landed: both suites drive
   the daemon in-process through its wire verbs; the navigation set
   first measured 0.143 — backlinks ignored which span a citation
   covered — and holds 1.000 with span-carrying edges; routing holds
   0.917, its one miss a paraphrase the hash geometry cannot bridge.
   Gate: `--fixtures --gate 0.746 --nav-gate 1.0 --route-gate 0.916`.)*
6. **P6 — migration & seeding**: v0 importer (parse v0 store snapshots
   from `~/.braind` directly — the record JSON shape is unchanged),
   assigning hierarchical names and origin; `braind corpus import` as the
   first user of the ingestion blueprint (source records + summary layer
   with `record` evidence) for `skills/` + `personas/`; the `skills/braind`
   seed procedures (§8.1); `braind reembed`; the CLI subcommand structure.
   *(Landed. `braind` takes `serve` (default) · `migrate` · `reembed` ·
   `corpus import` · `help`; `migrate` and `reembed` run standalone under
   the home's lock, `corpus import` is an MCP client of the running
   daemon. **migrate** parses `brains/*/store/records.jsonl`, cross-checks
   each snapshot against a replay of its journal (a missing or lagging
   snapshot is refused by brain name; a journal that exists but cannot be
   read is an error), collapses supersede chains under the head's id with the other
   members as aliases, embeds only current versions, rewrites links
   through the chain table to canonical pointers, maps `plan--x` →
   `plan/x`, pins `toolbox` + `personas`, and carries legacy records that
   predate the data standards as they are — tagged `v0-oversize` /
   `v0-unhashed` for a later relearn pass, never refused (the onyx v0
   home: 482 bodies over the cap, 2,737 unhashed file citations).
   Each brain is built in `.migrate-staging/` under the home — invisible
   to the catalog and the daemon — and moved into `brains/` only once
   complete, so an interrupted import leaves nothing half-visible and its
   rerun starts clean; `record` evidence is rewritten through the same
   mapping as links, to canonical pointers.
   `--dry-run` plans against a throwaway home (safe while a daemon runs);
   on onyx it plans 13 brains, 2,405 records → 2,366 entities, 0
   unresolved links. **reembed** rebuilds beside the live tables and swaps
   by renames (`knowledge.lance.reembed-new` / `-old`); every interrupted
   state resumes on rerun, and the daemon refuses a partition caught
   mid-swap; a rebuild in which any current record fails to embed is
   refused before the swap (the write path tolerates a vectorless chunk,
   a rebuild must not trade a working index for one), and so is one with any
   chunk or row projection lacking a ColBERT matrix, unless
   `--allow-missing-matrices` accepts that. Current versions are re-chunked
   from their record bodies, and records are encoded and committed in
   batches. **corpus import** reads markdown with a closed frontmatter
   (title, kind, topics, tags, tier, confidence, summary, evidence; v0's
   requires/see_also/role_type ignored), learns strict with a
   `path@sha256` file citation, revises under `--update` the record that
   holds a title (refusing a changed `kind` or `tier`, which a revision
   cannot carry), and runs the blueprint for a file over
   the body cap: the file as a `source`, the frontmatter `summary` as the
   record of its kind, grounded on the source's chunk range. The nine
   procedures ship in `seeds/braind/` (a skill owes a runnable command, so
   each cites the wire call it turns on). **install.sh** builds candle
   (CUDA when present), installs a marked binary and systemd user unit
   (paths made absolute and quoted), adopts the port of a kept
   `config.toml` and refuses a contradicting `--port`, and refuses to
   replace an unmarked binary or unit, a home holding v0 brains, or a
   busy port. Deferred to P7: importing `personas/` — the v0
   text names retired verbs (`list_brains`, `suggest_brains`) and
   plan-as-brain, so it is rewritten for v1 first; the v0 `skills/`
   playbooks are superseded by `seeds/braind`.)*
7. **P7 — client cutover**: clients register the v1 daemon (minus every
   v0 session workaround); restructure
   the plugin around the **nine user-facing skills** (§8.1) with the
   procedures seeded into `skills/braind` on first run (collapsing the v0
   `commands/` stubs + `skills/` playbooks), which also retires the
   `suggest_brains`/`maintenance` calls and journal-era guarantees flagged
   by the two Codex P2s on `2ad54e7`; smoke grows a live round-trip again.
   Onyx: **replace** the v0 unit with the v1 daemon and remove the stale
   hooks — strictly after the in8-proving freeze lifts.
   *(The repo half landed: `clients/claude-code` carries the nine skills
   as `skills/<name>/SKILL.md` contracts (invoked `/braind:<name>`; each
   fetches its procedure from `skills/braind`, and says how to seed it if
   missing), the v0 `commands/` stubs are gone, the plugin declares no MCP
   server (`install.sh` registers `brains` for Claude Code as the stdio
   shim), the
   `braind-agent` speaks the v1 dispatch contract (`plan get` first,
   explicit scope, typed pointers), the personas are rewritten for the
   v1 surface and import through the blueprint, and `smoke.sh` grows the
   live round trip (gated on the server exposing the v1 verbs; a
   models-free `smoke_daemon` example serves it in tests). Tools are
   `mcp__brains__*` from that one user-scope registration. The host half landed on onyx on
   2026-10-15: v1 replaced the v0 unit on the same port, `~/.braind` was
   migrated fresh (13 brains, 3,008 entities, 0 unresolved links; v0 is
   kept at `~/.braind-v0` with its units, binaries and client pieces
   under `rollback/`), `brains` is registered through the headersHelper,
   the plugin installs from the repo's local marketplace, and the v0
   commands, agent and PreCompact hook are gone from `~/.claude`.)*
8. **Later, gated on P5 settling**: external bridges (§9) in pull order;
   cross-host sync over the origin-prefixed namespace; freer SQL writes if
   a plan ever needs them.

Each phase lands green (tests + clippy + fmt + evals) before the next
starts; P2 was the risk phase (arrow/lancedb API surface) and P5.4 (the
bridge trait) is the next one — three bridges are enough to know whether
the abstraction is real, and it must not grow past three until they say so.

## 12. Decided-by-default (flag if you disagree)

- ColBERT matrices stored **f16** (space halves; MaxSim delta negligible).
- **Flat scan** below ~50k chunks; IVF (`braind index`) beyond that.
- Ledger `status` vocabulary is closed at five values (`open`,
  `in_progress`, `blocked`, `done`, `dropped` — readiness is derived,
  never stored); `item_type` is a free slug; `data` JSON is the escape
  hatch until a field earns a column.
- Plan = its own brain partition (`plan/<name>`, parent = project brain):
  retiring a plan drops its ledger *and* its vector space together —
  after distillation (§8.6).
- **Names** are hierarchical paths; a partition may be an interior node;
  canonical name = `origin_user/origin_host/path`, local addressing omits
  the prefix. `skills` is ONE utility brain with optional `skills/<domain>`
  sub-brains; `plan/` sits under the origin prefix like everything else
  but is exempt from sync.
- **Snippets are inlined in Lance; SQL never is.** Records stay in Lance
  as the knowledge plane's truth (moving them into SQLite was considered
  and rejected: the corpus payload *is* the text, and the descriptor
  model covers SQL without relocating anything).
- **Collections declare their schema** up front; inferring it from the
  first document was rejected because repeatable queries drift on an
  inferred schema. When collections exist, `items.data` is for one-off
  annotations only.
- **`query` is `SELECT`-only and open to every agent** — safe by
  construction (read-only connection + authorizer + timeout + row cap),
  not by gating. Writes stay behind the closed-vocabulary verbs.
- **Three bridges, then stop** (§9): corpus, row, view. `act` and
  `credential` are in the trait unused. External bridges wait.
- Semantic `discover` ranks catalog **descriptions**, embedded on the fly;
  the per-candidate probe `think` is an open fallback, not v1.0.
- Procedures behind the nine skills live in `skills/braind` records, seeded
  by the plugin; `SKILL.md` carries only the invariant contract. This
  *reverses* the earlier "skills ship with the plugin, versioned in git"
  default below for procedures — the API surface (which tools, what must
  be confirmed) stays pinned in git; how to do it well evolves in the
  brain, shared across agents on the host.
- **Open items** (marked so they are not mistaken for decisions): the
  verbatim-overlap heuristic; the discover probe; freer SQL writes;
  which external bridge goes first.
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
  `braind maintain`, `braind distill`, `braind connect` — the non-serve subcommands run as
  MCP clients of the daemon, or standalone by taking `braind.lock` while
  it is down. `connect` is a stdio MCP server relayed to the daemon, for
  clients that cannot run a headersHelper (Codex, agy): the token stays
  in the home, and each bridge process is its own transport session.
- **Write policy is convention, not enforcement**: v0's scoped job
  tokens do not return; "executors write only where directed" lives in
  the skill playbooks and dispatch prompts, audited via the ledger's
  event log and record origins.
