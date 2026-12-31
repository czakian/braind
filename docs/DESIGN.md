# braind — Design Document

**Status:** Draft v1 (migrated from `czakian/the-llm-council#1`; this repository is now its home)
**Date:** 2026-07-01

**braind** is a per-host daemon, written in Rust, that manages a set of embedded knowledge bases ("brains") for coding agents. Agents interact with brains over MCP (streamable HTTP) using four core verbs — **learn**, **think**, **relearn**, **forget** — plus attachment, export/import, and maintenance tools. Storage is LanceDB, retrieval is two-stage (dense ANN → ColBERT late-interaction reranking), embeddings run in-process via HuggingFace models on Candle, and every mutation is journaled to auditable, portable files.

## Vision

Agentic search that self-learns over time: braind keeps abreast of your projects on its own, forms a grounded and self-improving knowledge base of **federated brain regions**, and composes those regions at attach time so an agent instantly gets domain expertise through agentic search. Every design decision below traces back to one of those four properties — agentic search (§5.5), self-learning (§5.5 flywheel, §12), groundedness (evidence + re-ground, §3.2/§12.3), and composable federation (regions, manifests, attachment — §3.1/§5.5/§8, bootstrapped by the seeding protocol, §12.5).

The point is not storage — it is **agentic search that compounds**. Brains are federated regions of expertise (perf, build/test, prod metrics, per-project, per-plan) that compose at attach time: attach a set of regions and an agent instantly inherits grounded domain expertise it can search multi-hop (§5.5). Every use makes the system better: searches report back which records actually helped (reinforcement), missed queries become research assignments (deepen), project activity is continuously observed into episodic memory (observe), evidence is re-verified on cadence (re-ground), and old episodes are distilled into durable insight (synthesize). §5.5 describes this self-improvement flywheel end-to-end; §12 runs it in the background.

## 1. Goals and requirements traceability

| # | Requirement (as stated) | Where addressed |
|---|---|---|
| 1 | CRUD via `/learn`, `/think`, `/relearn`, `/forget` skills | §10 Skills, §9 MCP tool surface |
| 2 | Multiple agents interact with brains over MCP | §7 MCP server, §8 Sessions |
| 3 | Attach to multiple brains via auto-discovery + explicit command; attachment propagates to sub-session agents | §8 Attachment & discovery |
| 4 | Read-after-write per brain, multi-reader/single-writer, eventual consistency across brains | §6 Consistency model |
| 5 | Export/import all knowledge as auditable JSON/Markdown, portable across hosts | §11 Journal, export/import |
| 6 | ColBERT reranking, 700+-dim embeddings | §5 Retrieval pipeline |
| 7 | Rust MCP server over HTTP, HuggingFace transformers | §7 Server, §5.2 Embedding runtime |
| 8 | One server per host; all agents attach to it over HTTP | §7.1 Topology |
| 9 | Full lifecycle: prune, deepen, re-ground, dedupe, synthesize/compact via cadence-spawned background agents | §12 Lifecycle management |
| 10 | Bootstrap: seed new regions from research corpora (NotebookLM) and codebase archaeology; corpus import/export; auto-seed on create | §12.5 Seeding, §9 tools |
| 11 | Two-tier lifecycle: never-pruned seed corpus vs. aging learned knowledge; LLM-judged cross-region promotion | §12.7 Tiers & promotion |
| 12 | Retention without asking: session hooks + nightly dream cycle over transcripts | §10.1 Hooks, §12.6 Dream |
| 13 | Registry-driven expansion: attach → import → auto-create when no relevant brain exists | §8.5 Registry |

Requirements 1–9 are the original statement; 10–13 were derived from the Vision during design fine-tuning.

### Non-goals (v1)

- Multi-writer distributed brains (one host = one writer; cross-host is journal replication, §11.4).
- Serving non-local clients by default (localhost-only unless explicitly configured, §13.2).
- A general RAG product. This is purpose-built agent memory for coding workflows.

## 2. System overview

```text
┌────────────────────────────── host ──────────────────────────────┐
│                                                                   │
│  Claude Code session A ──┐                                        │
│    ├─ subagent A1 ───────┤   MCP over streamable HTTP             │
│    └─ subagent A2 ───────┤   http://127.0.0.1:27246/mcp           │
│  Claude Code session B ──┤   (X-Braind-Session header)            │
│  background maint agents ┘                                        │
│              │                                                    │
│              ▼                                                    │
│  ┌───────────────────────── braind ──────────────────────────┐    │
│  │  axum + rmcp (streamable HTTP server)                     │    │
│  │  ┌──────────┐ ┌───────────┐ ┌──────────────┐              │    │
│  │  │ session  │ │  brain    │ │  scheduler   │              │    │
│  │  │ registry │ │  registry │ │  (lifecycle) │              │    │
│  │  └──────────┘ └─────┬─────┘ └──────┬───────┘              │    │
│  │        ┌────────────┴─────┐        │ spawns `claude -p` / │    │
│  │        ▼                  ▼        ▼ agent CLI jobs       │    │
│  │  ┌───────────┐   ┌──────────────────┐                     │    │
│  │  │ embed     │   │ per-brain store   │                    │    │
│  │  │ service   │   │ Lance dataset +   │                    │    │
│  │  │ (candle)  │   │ RwLock + journal  │                    │    │
│  │  └───────────┘   └──────────────────┘                     │    │
│  └───────────────────────────────────────────────────────────┘    │
│                                                                   │
│  ~/.braind/                                                       │
│    config.toml, token                                             │
│    models/            (hf-hub cache: encoder + ColBERT)           │
│    brains/<name>/     data.lance/  journal/  exports/  brain.toml │
└───────────────────────────────────────────────────────────────────┘
```

One braind process per host owns all brain data on that host. Everything else — interactive sessions, spawned subagents, background maintenance agents — is an MCP client of that one process. That single-owner rule is what makes the consistency story (§6) simple.

**What this is, architecturally: a knowledge graph overlaid on vector storage, in a partitioned universe.** Three layers, each answering a different question:

- **Geometry** (embeddings, §5) answers *"what is similar to this?"* — dense vectors and ColBERT token matrices give every fragment a position; search finds entry points by proximity.
- **Structure** (the graph, §3.3) answers *"what does this connect to?"* — typed dependency edges, supersede chains, provenance, and backlinks give fragments their relationships; hops and closures navigate where similarity can't (a trace config is not *similar* to the SQL recipe that requires it).
- **Organization** (partitions, §3.1/§3.3) answers *"where does this live and who needs it?"* — brains partition the universe into domains with independent lifecycles, and the shared taxonomy is the coordinate system that keeps topics meaning the same thing across partitions, so regions can be routed to, composed, and promoted between.

Agentic search (§5.5) is the interplay: geometry to land, structure to navigate, organization to scope and widen. Deliberately, there is no graph database engine — edges are record fields plus a reverse index, and every traversal the design needs is shallow (leads, depth-1..2 closures). If deep multi-hop graph queries ever earn their keep, they slot in behind the same `links` schema; until then the graph is an overlay, not a second store to keep consistent.

## 3. Core concepts

### 3.1 Brain

A named knowledge base with its own Lance dataset, journal, config, and lock. Brains come in three scopes:

| Scope | Examples | Naming | Lives at |
|---|---|---|---|
| Global | `perf`, `build-test`, `prod-metrics` | free-form slug | `~/.braind/brains/<slug>/` |
| Project | one per repo/worktree | `project--<slug>-<hash8(repo-root)>` | `~/.braind/brains/…` (data) + optional in-repo `.braind/` (config + committed exports) |
| Plan | one per plan/initiative | `plan--<plan-id>` | `~/.braind/brains/…`, parented to a project brain |

Plan brains carry a parent pointer to their project brain; project brains may declare default global brains to co-attach (e.g. a Rust project auto-attaches `perf` and `build-test`).

### 3.2 Record

The unit of knowledge. Stored as one Lance row + one journal entry per mutation.

```jsonc
{
  "id": "01J9Z6K8Q2W3E4R5T6Y7U8I9O0",     // ULID — sortable, host-unique
  "brain": "perf",
  "kind": "insight",                       // fact | procedure | insight | decision | metric | episode | source
                                           //   each kind is a behavioral contract — see the type table, §3.3
  "title": "tokio mpsc beats crossbeam for our fan-in shape",
  "body": "…markdown…",                    // the knowledge itself
  "topics": ["rust/async/channels", "perf/benchmarks"],  // controlled taxonomy paths (§3.3)
  "tags": ["fan-in", "crossbeam-comparison"],             // free-form; recurring tags graduate into topics (§3.3)
  "evidence": [                            // what grounds this record (used by re-ground jobs, §12)
    {"type": "file",   "ref": "bench/fanin.rs@9f3c2e1", "note": "benchmark source"},
    {"type": "command","ref": "cargo bench --bench fanin", "expect": "mpsc ≥ 1.4x"},
    {"type": "url",    "ref": "https://…"},
    {"type": "notebook","ref": "notebooklm://<notebook>/<source>", "note": "grounded corpus source (§12.5)"}
  ],
  "tier": "learned",                       // seed | learned — seed corpus is never pruned; learned ages out (§12.7)
  "confidence": 0.9,                       // 0..1, decays and is restored by verification
  "utility": 0.4,                          // 0..1, feedback-derived: did this record actually help? (§5.5)
  "created_at": "2026-07-01T12:00:00Z",    // time discovered/learned
  "updated_at": "2026-07-01T12:00:00Z",
  "last_verified_at": "2026-07-01T12:00:00Z",  // last re-ground pass that confirmed the evidence
  "last_accessed_at": "2026-07-01T12:00:00Z",  // last think() hit
  "access_count": 3,                       // total think() hits; full per-access history in the access log (§11.1)
  "links": [                               // typed dependency edges to other fragments, cross-brain (§3.3)
    {"rel": "requires", "to": "perfetto:01J9X2…", "note": "the trace config that enables these tables"}
  ],
  "supersedes": null,                      // relearn chains: new record points at old
  "superseded_by": null,
  "tombstone": false,                      // forget() sets true; purge removes the row (journal keeps it)
  "origin": {"host": "devbox-1", "agent": "claude-code", "session": "s_…"}
}
```

Plus two vector columns (not in the JSON export of the record, recomputable):

- `vector`: `FixedSizeList<f32, D>` — dense document embedding (D ≥ 768, §5.1)
- `token_vectors`: `List<FixedSizeList<f32, Dt>>` — ColBERT per-token embeddings for MaxSim reranking

Long bodies are chunked — recursive structure-aware splitting (headings → paragraphs and fences → sentences → lines → words → characters) targeting ~200–300 tokens with **zero overlap**, per the fragmentation research ([docs/research/fragmentation.md](research/fragmentation.md); code splits at function/impl boundaries) — into child rows sharing a `record_id`. Chunk text is a verbatim slice of the body (heading lines included), and no chunk exceeds 300 tokens as priced by the conservative `TokenCounter`. The encoders refuse a document longer than their 512-token window instead of truncating it; only queries are truncated. The chunk bound is an estimate of the tokenizer, so a rare chunk still lands over the window: the write path embeds it as consecutive windows that cover all of it (its token matrix is the windows' matrices in order, its dense vector their length-weighted mean), so it stays one searchable chunk and nothing is cut off. Each chunk carries its index and a **heading breadcrumb** (the section path it fell under). Retrieval matches chunks; what gets *returned* is kind-dependent: atomic kinds return their whole (contractually small, §3.3) body, while `source` and other long records return the matched chunk in an envelope with expansion affordances — see §5.6.

The non-content fields are the record's **ranking and lifecycle metadata** — every one of them has a defined consumer, so nothing is tracked for its own sake:

| Metadata | Ranks (§5.3 blend) | Manages lifecycle (§12) |
|---|---|---|
| `evidence` | grounded records outrank bare assertions (via confidence restored by verification) | re-ground knows *what* to re-verify; promotion requires reproducible evidence |
| `created_at` (time discovered) | recency decay term | episode TTL; age input to prune scoring |
| `last_accessed_at` / `access_count` | recency of *use* feeds the decay term | unused knowledge becomes prune/compact candidates; high access drives re-ground priority and deepen |
| `utility` (from `feedback`) | records that actually helped rank above records that merely match | zero-utility learned records age out faster; high utility nominates for promotion |
| `confidence` + `last_verified_at` | stale/unverified knowledge sinks | re-ground candidate ordering; passive decay half-lives per kind |
| `tier` | — | seed corpus exempt from prune; learned ages out (§12.7) |
| `supersedes`/`superseded_by` | superseded records excluded from results (surfaced as leads) | supersede chains are how relearn/dedupe/synthesize retire records without losing history |
| `kind` | per-kind result handling (metrics carry timestamps, sources flagged raw) | per-kind decay half-lives, evidence contracts, prune eligibility (§3.3) |
| `topics` / `tags` | filtered retrieval; manifest centroids are built over topics | dream defrag curates: synonyms merged, recurring tags graduated into topics (§3.3) |
| `links` | dependency closure surfaces prerequisites alongside hits; backlinks are leads | link targets are load-bearing (never pruned from under a live record); dangling edges queue dream repair (§3.3) |

### 3.3 Information typing and taxonomy

**Kinds are contracts, not labels.** Each kind defines what the record asserts, what evidence it owes, how its confidence decays, and how the lifecycle jobs treat it. This is the table §5.3 (ranking), §12.3 (decay, prune), and the skills' classification step all read from:

| Kind | Asserts | Evidence it owes | Confidence decay | Lifecycle treatment |
|---|---|---|---|---|
| `fact` | a verifiable property of the world or codebase ("module X owns retry logic") | file ref, URL, or command | half-life 90d | re-ground verifies; dedupe merges; prunable when unused |
| `procedure` | how to do something, reproducibly ("release: run X, then Y") | command(s) with expected outcome | half-life 120d | re-ground re-runs the steps; superseded when the process changes |
| `insight` | a non-obvious conclusion plus the reasoning ("mpsc beats crossbeam for our fan-in shape because…") | derivation: `synthesized-from` ids, benchmark, or URL | half-life 90d | primary promotion candidate; the output kind of synthesize |
| `decision` | a choice made and why ("chose rmcp over rust-mcp-sdk because…") | ADR/PR/commit refs | **none** — decisions don't decay, they get superseded | never auto-pruned; retired only by a superseding decision |
| `metric` | a measured quantity at a point in time ("fan-in p99 = 41ms @ 9f3c2e1") | command/dashboard ref + timestamp | n/a — timestamped, so never "stale," it ages into history | synthesize compacts metric series into trend insights |
| `episode` | what happened ("bumped tokio, CI broke, fixed by…") | commit SHAs, CI run ids, transcript refs | 30d TTL to compaction | synthesize distills episode clusters into insight/procedure, then originals retire |
| `source` | undistilled corpus material (a chunked document) | origin URL/path | inherits its origin's staleness | seed-tier; refined by seed rounds; always flagged raw in results |
| `skill` | how an *agent* should perform a task — an executable playbook (steps, tool calls, judgment guidance) | successful-run refs (transcript/job ids); sandbox-verified commands | none — superseded on improvement | lives in toolbox regions (§10); `feedback` ranks competing playbooks; re-ground re-runs its commands; dream corrects it from observed failures; promotable project → global |
| `persona` | a role an agent assumes — mandate, constraints, focus, quality bar (§10.2) | outcome refs: runs performed under this persona (transcript/job ids) | none — superseded on refinement | lives in the personas region (§10.2); utility correlates personas with task outcomes; composable via `part_of`/`requires` links; promotable project → global |

A `learn` that violates its kind's evidence contract isn't rejected — it lands at reduced confidence with a `needs_evidence` flag, and re-ground/deepen queue it for grounding. Skills do the classification (§10); the server enforces the consequences.

**Taxonomy: `topics` vs `tags`.** Two vocabularies with different guarantees:

- `topics` — controlled, hierarchical, slash-delimited paths (`rust/async/channels`, `infra/ci/github-actions`, `db/lancedb`). One host-level taxonomy (`~/.braind/taxonomy.toml`) shared by all brains — a topic means the same thing in every region, which is what makes cross-brain routing, coverage stats, and promotion targeting coherent. Terms carry embeddings (like region manifests), so classifying a new record onto the taxonomy is cheap centroid similarity, and `think` filters on topics use a scalar index.
- `tags` — free-form; any writer can attach anything. Tags are the *provisional* vocabulary: cheap at write time, no gatekeeping.

The two are connected by **graduation**: the dream cycle's defrag phase (§12.6) curates the boundary — merging synonym tags, and when a free tag recurs across enough records, proposing it a place in the hierarchy and retagging its records (journaled `relearn` patches). The taxonomy is itself journaled, versioned, exported with every brain, and merged on import (term-by-term union; placement conflicts land in the dream queue to reconcile). Nobody hand-maintains it; it grows the same way the knowledge does — use first, curation on cadence.

**Dependency edges: `links`.** Fragmentation without edges loses the structure of knowledge. Writing a SQL query over a Perfetto trace is three fragments in three domains — the SQL recipe (`procedure`), the trace config that enables the right data source (`fact`), and which config produces which tables (`fact`) — and retrieval that returns the recipe without its prerequisites returns something unusable. So records carry typed edges to other fragments, and edges cross brain boundaries (`brain:record_id` targets) — links are what stitch federated regions into one navigable body of knowledge:

| `rel` | Meaning | Example |
|---|---|---|
| `requires` | using/understanding this fragment presupposes that one | SQL recipe → the trace config it assumes |
| `produces` | this config/procedure yields that data/artifact | `track_event` config → the slice tables it populates |
| `part_of` | composition into a larger unit | one recipe → the "trace analysis" playbook |
| `see_also` | weak association worth a hop | alternative approach, related gotcha |
| `contradicts` | open conflict, unresolved | queued for dream/re-ground to adjudicate — distinct from supersede, which is *resolved* conflict |

The vocabulary is closed like `kind` (edges drive behavior, so they must mean the same thing everywhere). System-maintained provenance (`supersedes`, `synthesized-from`, `promoted-from`) stays in its own fields — `links` are *knowledge-level* edges, authored by whoever writes the record (the `/learn` skill extracts "this assumes X" dependencies; synthesize/dream add edges when distilling; dedupe unions them on merge).

Edge semantics follow the consistency model: links are weak references, resolved at read time — never transactions across brains (§6). Three consequences, each turned into a feature: (1) an edge into an *unattached* brain comes back as an unresolved lead naming the brain — a precise routing signal that feeds the §8.5 expansion ladder (attach → import → the knowledge is already telling you where it lives); (2) a live record's link targets are **load-bearing** — prune never removes them from under it (§12.3); (3) a tombstoned or hard-forgotten target leaves a dangling edge, which queues dream repair (find the successor via the supersede chain, relink, or drop the edge with a journaled reason).

### 3.4 Session

A server-side context created by attach. It maps a session id → the set of attached brains + a default write target. All MCP calls carry the session id; subagents inherit it (§8.3).

## 4. Storage layer — LanceDB

**Choice:** Lance/LanceDB via the `lancedb` Rust crate, embedded (no separate DB server).

Why Lance over the alternatives:

| | LanceDB (embedded) | Qdrant/Milvus (server) | sqlite-vec / pgvector |
|---|---|---|---|
| Rust-native, in-process | ✅ crate | ❌ another daemon | ✅ / ❌ |
| MVCC + dataset versioning (time travel) | ✅ built-in | partial | ❌ |
| ANN indexes (IVF_PQ, HNSW) | ✅ | ✅ | limited |
| Multivector / late-interaction storage | ✅ (list-of-vector columns; native MaxSim in newer versions) | ✅ Qdrant only | ❌ |
| Ops burden for "one daemon per host" | none | high | low |

**Layout:** one Lance dataset per brain at `~/.braind/brains/<name>/data.lance`. Per-brain datasets (rather than one big table with a `brain` column) give us:

- independent locks → MRSW per brain falls out naturally (§6),
- independent compaction/index rebuilds,
- trivially portable brains (a brain directory is self-contained),
- per-brain embedding-model pinning (a brain records which model/dim produced its vectors).

Lance's atomic manifest-swap commits give crash safety; its versioning gives us cheap "as-of" reads for audit and safe concurrent reads during writes. Indexes: IVF_PQ (default) on `vector` once a brain exceeds ~10k rows; brute-force below that (exact and fast enough). Scalar indexes on `topics`, `tags`, `kind`, `tier`, `tombstone`, `updated_at` for filtered retrieval.

**Index freshness is part of read-after-write.** An ANN index only covers rows present at its last build, so vector search always runs as *combined search*: the IVF_PQ index over indexed fragments plus an exact brute-force scan over the unindexed tail (rows written since the last build), merged before ranking — Lance supports this natively. A record is therefore retrievable by `think` the moment `learn` acks, not the next time an index rebuilds. Index rebuilds are a background optimization (folded into the dream cycle's defrag phase once the unindexed tail crosses a threshold), never a visibility event — and per §6, none of this requires any client to reconnect or restart.

## 5. Retrieval pipeline

### 5.1 Models

Two models, both pulled from the HuggingFace Hub (via `hf-hub`) into `~/.braind/models/` on first run, pinned by revision in config:

| Role | Default | Dim | Why |
|---|---|---|---|
| Dense encoder | `BAAI/bge-m3` | 1024 (satisfies 700+) | strong retrieval quality, 8k context, multilingual, permissive license |
| ColBERT reranker | `answerdotai/answerai-colbert-small-v1` | 96/token | ~33M params — fast enough to encode queries per-call on CPU; near-SOTA rerank quality |
| (alt encoder) | `nomic-ai/nomic-embed-text-v1.5` | 768 (Matryoshka) | smaller/faster option, still ≥ 700 |
| (alt reranker) | `jinaai/jina-colbert-v2` | 128/token | multilingual, 8k context, heavier |

The encoder is a per-brain setting recorded in `brain.toml` and the export manifest — you can never mix vectors from different models in one brain; import re-embeds when models differ (§11.3). These are the portable defaults — §5.4 upgrades them on the GPU host this will actually run on.

### 5.2 Embedding runtime

**Candle** (HuggingFace's Rust ML framework) as the primary runtime — pure Rust, loads safetensors straight from the Hub, and supports the BERT/XLM-R families both models belong to. Feature-flagged `cuda`/`metal` backends; CPU is the baseline and is sized to be adequate (embedding happens at write time and at query time for one query string — not in bulk on the hot path).

Fallback (feature flag `ort`): fastembed-rs/ONNX Runtime for the same models, if a candle gap appears for a chosen architecture. The `Embedder` trait isolates this choice:

```rust
#[async_trait]
trait Embedder: Send + Sync {
    fn id(&self) -> &ModelId;            // model + revision + dim, stamped into brain manifests
    fn dim(&self) -> usize;
    async fn embed_docs(&self, texts: &[String]) -> Result<Vec<Vec<f32>>>;
    async fn embed_query(&self, text: &str) -> Result<Vec<f32>>;
}

#[async_trait]
trait LateInteractionEncoder: Send + Sync {
    async fn encode_doc(&self, text: &str) -> Result<TokenMatrix>;   // [tokens × Dt]
    async fn encode_query(&self, text: &str) -> Result<TokenMatrix>;
}
```

A single embed service task owns the models (loaded once, shared by all brains) and serves requests over an internal mpsc queue with micro-batching (batch up to 16 docs / 10ms window) so concurrent agents don't thrash the model.

### 5.3 Two-stage retrieval (think)

```text
query ──► embed_query (bge-m3) ──► Lance ANN top-K (K=100, filtered: tombstone=false, brains∈session)
      └─► encode_query (ColBERT)──► MaxSim rerank of K candidates ──► top-N (N=8 default)
                                        │
                                        └─ score = Σ_q max_d (q·d)  over stored token_vectors
```

- Document token vectors are computed at write time and stored in the `token_vectors` column, so reranking is pure math (a batched matmul + rowmax + sum — implemented in candle, no model forward pass for documents at query time). Only the query is ColBERT-encoded per call.
- If Lance's native multivector/MaxSim search is available in the Rust crate at build time we use it; otherwise MaxSim runs in-process over the K candidates. Either way the interface and scores are identical — this is an implementation detail behind `Reranker`.
- Final score blends the rerank score and the first-stage dense score with record priors: `score' = maxsim_z * w1 + dense_z * w2 + confidence * w3 + recency_decay * w4 + utility * w5`, both relevance terms z-scored over the candidate pool. Relevance holds 0.7 and each prior 0.1. How the 0.7 is split is a measured property of the encoder pair: with bge-m3 the dense score holds 0.30 and MaxSim 0.40, because the two encoders are of comparable strength and miss different things, and reranking alone scored below the dense stage it reranks; a dense model that has not been measured against the reranker has no share (`brain_embed::dense_rank_share`), so its candidates are reranked on MaxSim alone. `utility` is the feedback-driven prior from §5.5, maintained as an exponentially-weighted moving average over feedback outcomes (`used` = 1.0, `stale` = 0.25, `misleading` = 0.0; α and the neutral resting value in config) that decays toward neutral in the absence of feedback — records that repeatedly helped rank above records that merely match, but old credit fades and one bad outcome doesn't erase a helpful history. The recency term keeps brand-new records competitive against high-utility incumbents.
- Cross-brain queries fan out per attached brain in parallel, then merge candidates before the rerank stage so ColBERT ranks one unified pool (per-brain score normalization via z-scores).
- Every returned record gets `access_count += 1` and a journal access entry (async, off the read path — reads never take the write lock; see §6).

### 5.4 Hardware profiles and sizing

The primary deployment host has an RTX 5090 (32 GB GDDR7) and 32 GB system RAM. Model selection and batching are a config **profile**, not a code fork — the `Embedder` trait and per-brain model pinning (§5.1) make profiles swappable, and import re-embeds across them.

| | `cpu` profile (portable baseline) | `gpu` profile (RTX 5090 host — default there) |
|---|---|---|
| Candle backend | CPU | `cuda` feature, `device = "cuda:0"` |
| Dense encoder | `BAAI/bge-m3` — 1024-dim | `Qwen/Qwen3-Embedding-4B` — 2560-dim, MRL-truncated to 1024 for storage (fp16 ≈ 8 GB VRAM); `-8B` (4096-dim, ≈ 16 GB) if evals justify it |
| ColBERT reranker | `answerai-colbert-small-v1` — 96/token | `jinaai/jina-colbert-v2` — 128/token, 8k context, multilingual |
| Cross-encoder final stage | off | on — `BAAI/bge-reranker-v2-m3` over the post-MaxSim top-16 (≈ 1.2 GB VRAM); §5.3's blend then ranks cross-encoder output |
| Write-time micro-batch | 16 docs / 10 ms | 128 docs / 5 ms |
| Query embed latency | tens of ms | ~1–2 ms — negligible vs. ANN + MaxSim |

VRAM budget on the 5090: encoder 8–16 GB + ColBERT ~1 GB + cross-encoder ~1.2 GB leaves 14–22 GB headroom, so braind never needs to page models in and out — everything stays resident. Config still exposes `[embed] vram_budget` and `on_gpu_busy = "queue" | "cpu-fallback"` because a dev box GPU is shared with training runs and games; the degraded path (§13.2) already handles the model-unavailable extreme, this just handles the model-slow one gracefully.

System RAM (32 GB) is comfortable: Lance is disk-backed with mmap'd reads (the OS page cache does the work), the embed service RSS is dominated by tokenizer + activations (a few GB), and journal replay streams. The one thing to watch is token-vector storage, which dominates dense vectors ~6:1 (≈ 200 tokens × 128-dim fp16 ≈ 51 KB/record vs. 1024-dim dense fp16 at 2 KB) — token vectors are stored fp16, and the compact job (§12.3) is what keeps this bounded over years of accumulation.

Embedding-model quality is still a moving target in 2026 (newer open-weights releases keep leapfrogging); the design's answer is not a bigger default but the re-embed path: pin per brain, benchmark challengers on the M2 eval set, and migrate brains one export/import at a time.

### 5.5 Agentic search and the self-improvement flywheel

Single-shot `think` (§5.3) is the retrieval primitive; **agentic search** is a loop the calling agent drives on top of it. The §12.1 division of labor applies to search exactly as it does to maintenance — the server supplies fast mechanics and honest signals, the agent supplies judgment:

1. **Decompose** — the `/think` skill turns a task into several retrieval-friendly queries.
2. **Search** — parallel `think` calls across all attached regions.
3. **Hop** — every `think` response carries **leads**: each hit's `links` (dependency edges out, backlinks in — including unresolved edges into unattached brains, §3.3), the supersede chain around it, neighbors sharing evidence refs or tags, related-tag clusters, and per-brain coverage stats ("the plan brain had nothing above threshold for this"). Leads are what make search agentic rather than one-shot — the agent follows them like citations in a paper. Leads move *sideways* between records; `expand` and `within` (§5.6) move *vertically* into a document or topic when a hit says "the answer is in here." A caller working inside one brain's scope (a plan executor) can name it as `focus:` — the response then carries a **focus report** derived from coverage by rank, never by absolute score (cosine magnitudes aren't calibrated across queries or corpora): `leading` (the focus brain holds the top blended score), `trailing` (present but beaten — `best_other` names the winner, `margin` quantifies it), or `absent` (nothing in the candidate pool). The report is advisory drift telemetry for the caller's own escalation policy; the server never gates on it.
4. **Widen** — if coverage is weak, `suggest_brains` ranks unattached regions by region-manifest similarity (below); the agent attaches the best candidates and re-searches. This is the "compose regions to get instant domain expertise" move, available mid-task. If *nothing* relevant exists, widening escalates to auto-create-seed-attach (§8.5) — the search space gets a brain of its own and the session learns into it as it works.
5. **Synthesize** — answer from records, with citations, flagging stale/low-confidence sources. Non-obvious syntheses are optionally written back via `learn` (kind `insight`, evidence = `synthesized-from: [ids]`) so the next search on this topic starts warm instead of re-deriving.
6. **Reinforce** — the agent calls `feedback` with the ids that actually contributed (and any that were misleading or stale). This is the signal §5.3's `utility` prior feeds on.

Each turn of the loop generates the raw material for the background half of the flywheel:

| Signal from use | Captured as | Consumed by |
|---|---|---|
| Records that helped / misled | `feedback` entries | `utility` ranking prior (§5.3); misleading/stale flags queue re-ground (§12.3) |
| Queries with weak best-scores | query-miss log | deepen job researches the gap |
| Project activity (commits, PRs, CI results) | observe job → episode records | keeps project brains abreast without anyone calling `/learn` |
| Aging evidence | staleness scan | re-ground job re-verifies |
| Episodic sprawl | topic clusters | synthesize job distills into insights |
| Generalizable insight born in a project | high-utility learned records matching a global region's manifest | promote job (§12.7) — global regions compound from project work |
| The day's session transcripts | dream-cycle replay (§12.6) | missed insights expanded into records, the day's learns ground-truth validated, touched regions defragmented |
| Skill playbooks that worked or failed | `feedback` on `skill` records; failures visible in dream replay | utility ranks competing playbooks; dream queues `relearn` corrections — the toolbox improves itself (§10) |
| Which persona ran which work, and how it went | plan-brain episodes + `feedback` on `persona` records | utility encodes persona-task fit; plan decomposition and mid-task re-personas get sharper (§10.2) |
| A topic outgrowing its region | region manifests | `suggest_brains` routing; humans see it in `/brains status` |

**Region manifests.** Each brain maintains a small self-description: a synthesized "what this region knows" summary, its top taxonomy topics (§3.3), and centroid embeddings per topic. Refreshed by the synthesize job, stored in `brain.toml` + export manifests, and embedded so `suggest_brains` can rank regions against a query cheaply (centroid similarity — no full search). Manifests are also the human catalog: `/brains list` shows what each region is for, and exports carry the manifest so a brain imported on a new host is immediately routable.

Composition assumes regions are already rich — a freshly created region has nothing to compose. The seeding protocol (§12.5) is the bootstrap path: build a grounded corpus (NotebookLM for research, archaeology for codebases) and distill it into the region before its first attach.

### 5.6 Progressive disclosure — protecting the searcher's context

The scarcest resource in the search loop is not retrieval latency — it's the *calling agent's context window*. A `think` over regions holding imported research corpora could trivially return more text than the agent has room to read. So the response contract is progressive disclosure: cheap envelopes first, expansion on demand, and the server never decides to dump a document into the conversation.

**1. Result envelopes.** `think` returns envelopes, not documents: title, kind, topics, brain attribution, score, confidence/staleness flags, an evidence summary, leads — and an **excerpt**. For atomic kinds the excerpt *is* the body (their §3.3 contract requires atomic bodies, so they're inherently envelope-sized). For `source` and other chunked records it's the matched chunk with its heading breadcrumb (`"Qwen3 tech report › 4 Evaluation › 4.2 Long-context"`), which tells the agent where it landed inside the document without shipping the document.

**2. Response budget.** `think` takes `budget_tokens` (by default sized to the requested page, never below 4k). The server assembles results best-first until the budget is spent, then stops and says so: `truncated: true`, plus a cursor. An agent with a tight context asks for a smaller budget; nothing is silently dropped.

**3. Paging.** The ranked candidate list for a query is computed once against a pinned Lance dataset version (an MVCC as-of read), and the returned `cursor` pages deeper into *that* list — page two is ranks 9–16 of the same ranking, stable even while writers land new records. Cursors are session-scoped and expire with the session's idle TTL (§8.3).

**4. Expanding outward — the `expand` tool.** From any hit, the agent can widen its view of the enclosing document without a new search:

- `expand { id, view: "outline" }` — the record's heading tree with per-section chunk counts: the map of the document.
- `expand { id, section: "4.2" }` — the chunks of one section.
- `expand { id, chunk: 14, dir: before|after|both, n: 2 }` — neighboring chunks around the hit, for when the answer straddles a chunk boundary.
- `expand { id, view: "dependencies", depth: 1 }` — the hit's `requires`/`produces` closure as envelopes (§3.3): the Perfetto SQL recipe arrives *with* the trace config it presupposes, in one call, budget permitting. Unresolved cross-brain edges come back named, not silently dropped.

Every expand response spends against the same `budget_tokens` discipline, so even "give me the section" can't blow the window.

**5. Going deeper — scoped re-search.** `think` takes `within: { record?: id, topic?: path }`: re-search *inside* one document or one taxonomy subtree (a filtered ANN query — record_id/topic are scalar-indexed, §4). The deep-dive flow is: broad `think` → envelope says the answer lives in this corpus doc → `expand outline` to see its shape → scoped `think within` the doc for the precise chunks → `expand` neighbors to read around them. Sideways movement (leads, §5.5) hops between records; `expand`/`within` move vertically into one.

The division of labor stays honest: the server does truncation, paging, and scoping mechanically; the *agent* decides what deserves its remaining context — which is exactly the §12.1 principle applied to the read path.

## 6. Consistency model

Guarantees, in order of strength:

1. **Per-brain read-after-write.** A `learn`/`relearn`/`forget` acknowledged to a client is visible to every subsequent `think` on that brain, from any session.
2. **Per-brain multi-reader / single-writer.** Any number of concurrent readers; at most one in-flight write per brain.
3. **Cross-brain eventual consistency.** No transaction spans brains. Derived cross-brain state (e.g. a synthesis that reads `perf` and writes a project brain) is eventually consistent.
4. **Cross-host eventual consistency.** Journal shipping (§11.4); last-write-wins per record id with supersede chains preserved.

Mechanics — all downstream of the single-owner rule (§2):

- braind is the only process that opens brain datasets for write. An advisory file lock (`~/.braind/braind.lock`) enforces one daemon per host; `brainctl` talks to the daemon rather than touching data directly.
- Each brain holds a `tokio::sync::RwLock<BrainHandle>`. Writers take the write lock, append the journal entry (fsync), commit the Lance write (atomic manifest swap), bump the cached latest version, then release. Journal-before-commit means a crash between the two is repaired on startup by replaying the journal tail against the dataset version — the journal is the WAL.
- Readers take the read lock only long enough to clone the current dataset version handle, then search lock-free against that immutable snapshot. Lance MVCC means an in-progress write never disturbs them. Because the writer bumps the cached version before releasing the write lock, any read that starts after a write is acknowledged sees it → read-after-write.
- Access-count bumps and other read-side telemetry go through the writer queue asynchronously; they are allowed to lag (they're statistics, not knowledge).

**Durability across restarts.** Everything above survives a daemon restart or host reboot by construction: Lance datasets (records, vectors, ANN and scalar indexes) are disk files with mmap'd reads — no in-memory database, no post-boot index rebuild — and the fsync'd journal repairs any crash between journal append and Lance commit on startup. Runtime state is persisted deliberately in `~/.braind/state/` rather than lost:

- **Scheduler last-run timestamps** — cadence jobs resume where they left off instead of re-running or silently skipping a period.
- **Harvest queue** — hook enqueues (§10.1) are appended to disk before the hook gets its ack; anything genuinely in flight at crash time is covered by the dream cycle's nightly transcript re-read.
- **Query-miss log** — on disk with its 30-day window (§11.1); deepen's research queue survives.
- **Session registry** — attach sets are checkpointed on change. After a restart, a client presenting a known `X-Braind-Session` id resumes seamlessly; an unknown/expired id returns a `session_expired` error that the skill layer answers by re-running `attach_brains { auto: true }`. Worst case, a reboot costs each live session one cheap re-attach — never data.

The only state lost by design is in-flight read-side telemetry (the async access-count bumps above) — statistics, allowed to lag, explicitly not knowledge.

## 7. MCP server

### 7.1 Topology

- One braind per host (requirement 8), listening on `http://127.0.0.1:27246/mcp` by default (27246 = "BRAIN" on a phone keypad; configurable). All agents on the host — interactive sessions, their subagents, and scheduler-spawned maintenance agents — connect to this one endpoint.
- Transport: MCP **streamable HTTP** via the official Rust SDK (`rmcp`, feature `transport-streamable-http-server`) mounted in an axum app. Streamable HTTP (not stdio) is what makes "many clients, one server" work, and gives us server→client progress notifications for long operations (export, maintenance).
- The same axum app also serves non-MCP endpoints: `GET /healthz`, `GET /metrics` (Prometheus), and `GET /ui` (later: tiny read-only brain browser).

### 7.2 MCP crate choice

The Rust MCP ecosystem (mid-2026) has several viable server crates; this design standardizes on `rmcp` but is deliberately thin at the protocol boundary so the choice is swappable:

| Crate | What it offers | Fit |
|---|---|---|
| `rmcp` (official, modelcontextprotocol/rust-sdk, v1.8+) | Official protocol conformance; `transport-streamable-http-server` feature; `#[tool]`/`tool_router` macros generate tool schemas from typed handler signatures; mounts into axum | **Chosen.** We already want axum for `/healthz`, `/metrics`, `/ui`; official conformance tracks protocol revisions fastest; the tool macros eliminate hand-written JSON schemas for the §9 surface |
| `rust-mcp-sdk` | HyperServer (axum-based) bundling streamable HTTP + SSE, built-in transport session management, DNS-rebinding protection, `mcp_tool` derive macros | Strong alternative; its bundled server would replace some of our axum wiring. Revisit at M1 if rmcp's server ergonomics disappoint |
| `pmcp` / `mcpkit` / `async-mcp` | Enterprise observability / protocol edge / minimalist stdio, respectively | Not needed: we bring our own tracing/metrics, and stdio-only is disqualifying (§7.1) |

One clarification that holds regardless of crate: **transport-level MCP sessions are not braind sessions.** A streamable-HTTP session is per-connection; a braind session (§8.3) is a brain-attach context deliberately shared across many connections (a session and all its subagents). So the `X-Braind-Session` registry stays in our code even if the chosen crate manages transport sessions — the two layers compose rather than compete. All protocol handling is confined to a single `mcp.rs` module in the `braind` crate; tools are implemented against `brain-core` traits, so swapping SDKs touches one file.

### 7.3 Auth

Localhost-only bind by default. Clients present a bearer token from `~/.braind/token` (0600, generated on first start). This keeps other local users out on shared machines and is the hook for remote/TLS deployment later. Maintenance agents spawned by the scheduler get a scoped token (allowed brains + expiry) so a runaway background agent can't touch unrelated brains. Scopes follow the job's actual write surface: a promote job's token covers its source brain *plus* the candidate target regions the server nominated; a dream job's covers the brains active that day; only interactive sessions (full user token) can trigger auto-create (§8.5).

### 7.4 Client configuration (Claude Code and friends)

```jsonc
// .mcp.json (project) or ~/.claude/mcp.json (user)
{
  "mcpServers": {
    "brains": {
      "type": "http",
      "url": "http://127.0.0.1:27246/mcp",
      "headers": { "Authorization": "Bearer ${BRAIND_TOKEN}" }
    }
  }
}
```

Subagents spawned by a session reuse the same server config and inherit the session id (§8.3), so requirement 3's "every sub-session agent" attachment comes for free.

## 8. Brain attachment and discovery

### 8.1 Explicit attach

The `attach_brains` tool (or `/brains attach perf,build-test` skill) attaches named brains to the calling session. `create_brain` makes new ones. A session's attach set has one **write target** (default: the project brain if present, else the first attached brain); `learn` takes an optional `brain` argument to override per call.

### 8.2 Auto-discovery

`attach_brains { auto: true, cwd: "/path/to/repo" }` resolves, in order:

1. **Project brain** — walk up from `cwd` to the repo root; identity is `project--<slug>-<hash8(canonical repo root)>`. Created on first attach. If the repo contains `.braind/brain.toml`, its settings (name override, default co-attached brains, encoder choice) apply.
2. **Plan brains** — any brain with `parent == project brain` and `status == active`, or an explicit `plan` argument.
3. **Global defaults** — from `~/.braind/config.toml` `[defaults] attach = ["perf", "build-test"]` plus the project's `.braind/brain.toml` `attach = [...]` list.

Hosts stay authoritative for data; the repo only carries config + exports, so cloning a repo on a new machine and attaching reconstructs the same brain topology (and import can seed it from committed exports, §11).

Auto-discovery answers "what should this session attach by default"; `suggest_brains` (§5.5) answers "what else would help right now" — agents widen their attach set mid-task when region manifests show an unattached brain covers the topic better.

### 8.3 Session inheritance

`attach_brains` returns a `session_id`. The client-side skill writes it to the environment (`BRAIND_SESSION`) so every subagent the session spawns sends the same `X-Braind-Session: <id>` header and lands in the same attach set — no per-subagent attach calls. Sessions idle-expire after 24h (touching any tool renews); expiry only forgets the attach set, never data.

### 8.4 Session-scoped tool behavior

All knowledge tools implicitly operate on the session's attached brains: `think` searches all of them (with per-brain result attribution), `learn` writes to the write target, `forget`/`relearn` address records by id (brain is derivable from the id via the registry).

### 8.5 Registry, expansion, and auto-creation

The brain registry is not just bookkeeping — it is the **expansion surface** for search. It catalogs every brain on the host (attached or not) with its region manifest (§5.5), record counts, tier breakdown, health, and last activity, plus any importable brains it knows about from configured export locations (a repo's `.braind/exports/`, a synced corpus directory). `list_brains` reads it; `suggest_brains` ranks across all of it. A session's attach set is a working set drawn from the registry, never a boundary on what knowledge is reachable.

Expansion escalates through three levels, each triggered by the same signal — coverage is weak for what the agent is doing:

1. **Attach** — `suggest_brains` finds a relevant existing region → attach it and re-search (the §5.5 widen move).
2. **Import** — the registry knows of a relevant *importable* brain that isn't materialized locally → `import_brain` it, then attach.
3. **Create** — nothing relevant exists for the project or the search space (or both): `suggest_brains`' best manifest similarity is below floor and query-misses are accumulating on a coherent topic cluster → **auto-create**: `create_brain` (which kicks off auto-seed rounds, §12.5), attach it, and keep working — the session `learn`s into it as it goes, so knowledge gained while working the gap is retained from minute one rather than lost to the void between regions.

Auto-creation is governed by config so brain-space doesn't sprawl:

```toml
[registry]
auto_create = true            # allow level-3 expansion without a human in the loop
similarity_floor = 0.35       # below this, no existing region is "relevant"
min_miss_cluster = 3          # distinct query-misses on one topic before creating
provisional_ttl = "30d"       # auto-created brains start provisional
```

Auto-created brains start **provisional**: named from the topic cluster, journaled with the triggering queries as their reason, and flagged in `/brains status` for human review. A registry-review pass (piggybacking on the weekly synthesize cadence) either graduates a provisional brain that has accumulated real use, merges a thin one into its nearest neighbor region (import + tombstone), or archives it — so a bad auto-create costs nothing permanent.

## 9. MCP tool surface

| Tool | Args (essentials) | Behavior |
|---|---|---|
| `learn` | `title`, `body`, `kind?`, `topics?`, `tags?`, `links?`, `evidence?`, `brain?`, `confidence?` | Embed (dense + ColBERT), classify onto the taxonomy if `topics` omitted (§3.3 centroid similarity), journal, insert. Returns record id. Near-duplicate check first: if cosine ≥ 0.95 vs an existing record, returns `duplicate_of` instead of inserting (caller may force). |
| `think` | `query`, `n?`, `brains?`, `filter?` (kind/topics/tags/min_confidence), `within?` (record/topic), `budget_tokens?`, `cursor?`, `include_stale?`, `focus?` | Two-stage retrieval (§5.3) across attached brains, returned as budget-capped **envelopes** with stable cursor paging (§5.6). Envelopes carry scores, brain attribution, evidence, staleness flags, and **leads** (§5.5: supersede chains, shared-evidence/tag neighbors, per-brain coverage) for agentic hopping. `within` scopes the search inside one record or topic subtree. `focus` names a searched brain and adds the §5.5 focus report (`leading`/`trailing`/`absent` + margin) — advisory drift telemetry, never a gate. |
| `expand` | `id`, `view: outline` \| `section` \| (`chunk`, `dir`, `n`) \| (`view: dependencies`, `depth`), `budget_tokens?` | Progressive disclosure into one record (§5.6): document outline, one section's chunks, neighbors around a hit chunk, or the record's dependency closure (§3.3) — same budget discipline as `think`. |
| `suggest_brains` | `query` \| `task` | Ranks unattached regions by manifest-centroid similarity (§5.5); returns brains with a `why`. The mid-task "widen" move. |
| `feedback` | `ids`, `outcome: used\|misleading\|stale`, `note?` | Reinforcement from the searching agent (§5.5): updates `utility` EWMAs (§5.3); misleading/stale flags queue the record for re-ground. Journaled in the access log. |
| `relearn` | `id`, `patch {title?/body?/tags?/evidence?/confidence?}` \| `supersede_with {new record}` | In-place patch (re-embeds if body changed) or supersede: insert new record with `supersedes: id`, mark old `superseded_by`, journal both. |
| `forget` | `id` \| `filter`, `hard?` | Tombstone (default) — excluded from `think`, retained in Lance + journal for audit. `hard: true` deletes the row; the journal entry (with full prior record) remains the audit trail. |
| `attach_brains` | `brains?` \| `auto?`, `cwd?`, `plan?` | §8. Returns `session_id`, attach set, write target. |
| `detach_brains` | `brains` | Remove from session attach set. |
| `list_brains` | `scope?` | Registry listing with record counts, sizes, last activity, encoder, health. |
| `create_brain` | `name`, `scope`, `parent?`, `encoder?`, `seed?` | Create + register. Unless `seed: false`, enqueues auto-seed research rounds (§12.5) so the brain hits the ground running. |
| `import_corpus` | `brain`, `sources` (paths/urls/notebook), `distill?` | Bulk-ingest raw sources into the brain's Lance dataset: chunk (§3.2), embed, one record per source unit at `kind: source`, `tier: seed`. `distill: true` additionally runs a seed round to refine raw chunks into atomic records (§12.5). |
| `brain_status` | `brain` | Counts by kind, staleness histogram, dup-cluster estimate, index state, journal lag, last maintenance runs. |
| `export_brain` | `brain`, `format: jsonl\|markdown\|both`, `since?`, `tier?`, `audience?: host\|repo` | §11.2. Returns export path + manifest hash. `tier: seed` exports just the seed corpus as a portable unit; `audience: repo` (default for `.braind/exports/`) applies the privacy filter — transcript-derived records excluded unless marked shareable. |
| `import_brain` | `path`, `mode: merge\|replace`, `re_embed?` | §11.3. |
| `maintenance` | `brain`, `op: candidates\|apply`, `task: observe\|prune\|dedupe\|reground\|synthesize\|deepen\|promote\|dream\|seed\|harvest`, `payload?` | The mechanics half of lifecycle jobs (§12.3–§12.6): server computes candidates (activity deltas for observe, the day's transcript paths + journal deltas + miss log for dream, repo inventory for seed); agents judge; server applies. |

All tools return structured JSON content; errors use MCP error codes with machine-readable `reason` fields so agent retries can be conditional.

## 10. Skills — /learn, /think, /relearn, /forget

Skills are thin, judgment-bearing wrappers over the tools — and a skill playbook is itself knowledge, so it lives where knowledge lives: **in the database, not in static files**. Playbooks are `kind: skill` records (§3.3) in **toolbox regions** — a global `toolbox` brain for the universal verbs, plus per-domain toolboxes that attach like any other region and ride the same lifecycle. The Claude Code plugin shrinks to a bootstrap layer:

- **Stubs** — stable slash-command entry points (`/learn`, `/think`, …). A stub's first act is fetching its current playbook from the toolbox (`think {filter: {kind: skill}}` scoped to the verb's topic, then `expand`) and following it. Each stub embeds a fallback copy of its playbook so an unreachable daemon degrades the skill, never kills it.
- **Hooks** (§10.1) — necessarily stay client-side files: the client must know to fire them before any server is consulted.
- **`skills/` in this repo is the seed corpus, not the runtime source** — installing the plugin seeds/updates the toolbox brain from it (`import_corpus` + distill). From then on the journal is the version history and the flywheel improves playbooks in place.

Skills-as-records is what makes the toolbox **self-improving**: `feedback` on a skill record measures whether the playbook actually worked, and utility ranks competing playbooks for the same task; dream's replay (§12.6) sees a playbook fail in a transcript and queues the `relearn` that fixes it; re-ground re-runs a skill's embedded commands in the evidence sandbox so playbooks can't silently rot; promotion lifts a project-local playbook into the global toolbox once it generalizes. The same mechanism covers the **maintenance job prompts** (§12.2): each job's prompt is a toolbox record fetched at spawn time, so background jobs improve without redeploying braind.

What each playbook adds beyond the raw tool:

| Skill | What the skill layer adds beyond the raw tool |
|---|---|
| `/learn [brain] <insight>` | Distill the conversation into a durable record: proper title, atomic body, evidence extraction (file refs with commit SHAs, commands with expected output, URLs), kind classification against the §3.3 contracts, topic/tag suggestion. Calls `think` first to detect "we already know this" → routes to `/relearn` instead. |
| `/think <question>` | Runs the agentic search loop (§5.5): decompose into queries, `think` across attached regions, hop on leads, widen via `suggest_brains` when coverage is weak, then synthesize an answer from the returned records with citations (`[perf:01J9Z…]`), flagging stale/low-confidence records instead of silently trusting them. Closes the loop with `feedback` on the records that mattered, and offers to `learn` non-obvious syntheses back. |
| `/relearn <id \| description> <correction>` | Locate the target record (by id or via `think`), decide patch vs supersede (rule of thumb: meaning changed → supersede; wording/metadata → patch), update evidence, and note why in the journal `reason` field. |
| `/forget <id \| description>` | Locate, confirm with the user when matched by description rather than id (destructive-ish), tombstone by default, explain that journal history is retained. |
| `/brains [attach\|detach\|status\|list] …` | Attachment management + human-readable status. `/brains attach auto` = §8.2 discovery. |
| `/brain-export`, `/brain-import` | Wrappers over export/import with sensible defaults (export both, into the repo's `.braind/exports/` for project brains so knowledge rides along in git). |
| `/seed <brain> [--notebook <id> \| --sources <urls…> \| --repo <path>]` | Runs the seeding protocol (§12.5): research flow builds/interrogates a NotebookLM corpus, codebase flow runs architecture archaeology over a repo. Ends with the seed report and manifest refresh so the region is routable immediately. |
| `/dev <role \| task>` | Explicitly enables a persona (§10.2): `/dev architect` adopts the named role directly; `/dev "migrate the storage layer"` searches the personas region for the best-fitting role(s). Either way it composes base + overlays and adopts the result (mandate/constraints/quality bar into working context). Re-invoked mid-task to swap or stack when the work shifts; reports persona `feedback` at completion. |

Stub frontmatter marks `learn`/`relearn`/`forget` as requiring the brains MCP server, and each stub documents the session-inheritance env var so subagent-spawning flows keep working. Playbook *content* changes never require a plugin update — only new entry points or hook changes do. The daemon stays agent-agnostic throughout: any MCP client gets the tools — and the toolbox — without the Claude Code stubs; the stubs are convenience, the toolbox is the source of truth.

### 10.1 Hooks — making learning automatic

Skills rely on someone invoking them; hooks make the flywheel run without being remembered. The plugin ships Claude Code hook configs alongside the skills:

| Hook | Fires | Does |
|---|---|---|
| **SessionStart** | new session in a repo | `attach_brains { auto: true }` (§8.2) — every session starts attached, with auto-create (§8.5) covering repos that have no brain yet — and adopts the default persona for the context (§10.2), completing the purpose/knowledge/role triad. Initialization stops being a step anyone can forget |
| **Stop / SessionEnd** | session concludes | Enqueue a **harvest** of this session (below): durable insights not yet written → `learn`; corrections to records that proved wrong → `relearn`; `feedback` for records used but never credited |
| **PreCompact** | context about to be summarized | Enqueue a harvest of the session so far — anything load-bearing gets written to the brain *before* compaction can lose it. The brain, not the context window, is where knowledge survives |

Harvest hooks are deliberately **thin**: they post a harvest request to braind (session id + transcript path) and exit immediately. A short-lived headless harvest agent (same runner machinery as §12.2) processes the transcript within minutes. This keeps session end fast, keeps PreCompact from competing for the very context window that's already full — the harvester reads the *transcript*, not the live context — and makes harvest crash-safe: a dropped request costs nothing, because the dream cycle (§12.6) re-reads all of the day's transcripts as the nightly backstop.

Hooks are the client-side complement to the server-side `observe` job (§12.3): `observe` captures what happened in the repo (commits, PRs, CI); hooks capture what happened in the *conversation* — decisions made, dead ends hit, insights reasoned out — which never lands in git history. Both feed the same brains; between them, knowledge is retained whether or not anyone thinks to ask for it. Hooks are necessarily best-effort and in-the-moment; the nightly dream cycle (§12.6) re-reads the day's transcripts with hindsight and catches what they missed.

### 10.2 Personas — composable roles as knowledge

The toolbox answers *how* to do a task; **personas** answer *who the agent is while doing it*. A persona is a `kind: persona` record (§3.3) in a dedicated `personas` region, searchable over the same MCP surface as everything else. Its body has a fixed shape:

- **Mandate** — what this role is for ("implement the planned change; nothing else").
- **Constraints** — what it must not do: scope limits ("don't refactor beyond the task"), tool discipline, budget hints. Constraints are the point — a persona exists to keep an agent *constrained and focused*, not to flatter it.
- **Focus & priorities** — what to optimize when goals tension (correctness over speed, reproduction before fix).
- **Quality bar** — exit criteria: what "done" means for this role.
- **Links** — `requires` edges to the toolbox skills this role runs on (a reviewer persona requires the review playbook), and `part_of` edges for composition.

**Composition.** Personas compose like brains attach: a **base role** (`dev/architect`, `dev/implementer`, `dev/reviewer`, `dev/debugger`, `research/analyst`) plus **overlays** (`domain/rust-perf`, `project/braind-conventions`) stack into one effective persona — `/dev architect` on this project yields `dev/architect` + `project/braind-conventions` automatically. The composition rule keeps stacking safe: *overlays may narrow the mandate and add constraints; they can never widen what the base role allows.* And persona constraints layer on top of security (§7.3) — a persona is focus, never an escalation path.

**The attach-time triad.** Personas are handed out *alongside brain attachment*, and together they are what it means to initialize an agent: **purpose** (the plan/work item it's spawned for), **knowledge** (the attached regions, §8), and **role** (the composed persona). One handshake, three dimensions — an agent starts knowing what it's for, what it knows, and who it is. The SessionStart hook (§10.1) delivers all three for interactive sessions; plan decomposition delivers them per-subagent.

**Plan decomposition.** When a plan is created, the planning agent decomposes it into roles: each work item gets persona ids pinned in the plan brain alongside the work — and the regions that work needs. Spawning a subagent hands it the full triad with the inherited session (§8.3) — the subagent starts constrained to exactly its slice, attached to exactly the knowledge that slice needs. The plan brain's episodes record which personas ran which work, which is what makes selection *learnable*.

**Dynamic re-personas.** The agent itself searches the region mid-task: when the work shifts ("this stopped being implementation and became debugging"), a `think` over `kind: persona` with the current task description returns better-fitting roles, and the agent swaps or stacks an overlay on the fly — the `/dev` stub makes it one call. Persona changes are reported via `feedback` on the persona record, so the flywheel closes: utility comes to encode *"this persona produces good outcomes on this kind of task"*, dream's replay correlates persona choices with how sessions actually went, and selection gets sharper with use. Personas are seeded like skills (starter set in `personas/`, imported at install) and improve in place from there.

### 10.3 Dilution-aware dispatch routing (`/agentic-fork`)

Classic `/agentic` keeps the root window clean and dispatches every unit of work to a context-isolated `braind-agent` that re-grounds from scratch. `/agentic-fork` runs the same loop but routes dispatch by **attention dilution**: the orchestrator maintains a small **curated shared base** that on-locus forks inherit (skipping the re-grounding a fresh agent pays), and sends divergent or budget-busting work to a fresh minimal-pack agent instead. The design is **motivated by, not lifted from**, the attention-dilution literature (notebook `71e2dcf5`: *Softmax-Dilution/SeKV/CentroidKV/K-VEC/CLT*, incl. the *Cognitive Load Mapping* note): those mechanisms operate on softmax entropy and the KV cache *inside a single model's inference*, which an orchestrator cannot read, so every operational signal here is re-derived to something braind can compute.

**The honest correction.** A fork inherits the parent's *full* window, so it cannot reduce a sub-agent's dilution — it copies it. Fork is a **context-reuse (efficiency)** lever; **accuracy** comes only from keeping the shared base small (curation) and isolating divergent work in a **fresh** agent with a minimal pack. A fork off a bloated root propagates the bloat.

**Cognitive-Load lens.** The three CLT load types map to computable mechanisms: *intrinsic* (task complexity) → the categorical `think.focus` signal (`leading`/`trailing`/`absent`, never the advisory `margin`) of the work against the base; *extraneous* (distractor bloat) → a **curated-base token budget** (Σ of the base's materialized-record token sizes, tracked in the manifest — the model window's live fill is not readable, so this is the lever, not a ~70% window gauge); *germane* (reusable schema) → the `plan/context-base` manifest and its immutable **`K_true` anchor** (charter, success criteria, pinned contracts, never evicted — the SSGM dual-track idea and braind's own "anchor on the context pack" rule, which keeps curation from degenerating into hoarding).

**Four routing actions**, all on computable triggers: *keep* on-locus micro-work in-context; *fork* a plan-DAG-successor phase that is on-locus while the base is under budget; *spawn fresh* when work is off-locus (`focus:"absent"`) or the base is at/over budget; *reconcile* the base to `K_true` at plan stage seams and on a periodic cadence (a practice, not a proven `O(N·ε)` bound — that needs a formal TMS we don't have). Compaction is the reset, not a step-count horizon. The base is realized as **both** a plan-scoped `<slug>--cbase` brain (the assessable index — `focus` needs a brain name) **and** the body-authoritative `plan/context-base` record (the enumerable membership, since a brain's contents can't be listed); materialize/evict is root-only, read-modify-write, and reference-counted (a `learn` `duplicate_of` collapse can share one index record). The two-tier base — a materialized core plus a signifier shell of refs `expand`ed on demand — is braind's ordinary `outline→expand` lazy-loading, structurally analogous to SeKV's summary→zoom-in but not its SVD reconstruction. A fork also inherits the root's *persona*, so every fork prompt opens with an inline **re-persona** to its executor role (the §10.2 dynamic re-persona, driven from the dispatch) — an un-re-personaed fork stays an orchestrator, whose constraints forbid writing feature code. Fork is probe-gated with a classic `braind-agent` fallback, so the four decisions run whether or not the harness offers `subagent_type:"fork"`.

**Native locus telemetry.** The daemon computes the centroid the routing reads (the encoder lives server-side, so this is measured, not estimated). Every `think` naming a `focus:` brain observes its query against that brain's **query-stream locus** — an EMA centroid (`c_t = α·q_t + (1−α)·c_{t−1}`, `[locus]` config, α=0.35 default) persisted as a `locus.json` sidecar (telemetry, not knowledge: not journaled, not exported, reset on encoder change per §5.1). The focus report carries: `step_drift` (this query vs the prior centroid — computed *before* the update, so a query cannot absorb into the centroid and mask its own drift), `seam` (the drift broke the stream's own rolling `μ + sensitivity·σ` boundary — the surprisal-style segmentation signal made relative because cosines are uncalibrated; it cannot fire before `min_history` observations), and `anchor_drift` (the updated centroid vs the brain's **manifest centroid** — the SSGM dual-track: the locus is the mutable trajectory, the manifest moves only on explicit refresh, so re-pinning the anchor and reconciling the base are the same act). These feed the orchestrator's **dynamic re-planning loop**, whose objective function is the charter's success criteria — telemetry marks *new information*, and every reaction is an optimization step toward the goal, never mere drift-following: a mid-stage seam cues the architect to re-decompose the affected frontier (new phases trace to criteria, obsoleted phases are pruned — re-planning may shrink the plan); a rising anchor trend asks *toward or away from the criteria?* — toward means re-curate and re-pin, away means reconcile back to `K_true`; a criterion the new information invalidates goes back to the user (supersede the charter, §10.2's revised-decision rule). All advisory — the policy lives in the playbook, never the server.

**Delegated lateral forks.** Fork is caller-relative — it copies *whoever calls it* — so an executor can fork too, and for escalated questions **entangled with the executor's own working state** the root's best routing is sometimes "fork the researcher from *your* context" rather than a cold investigator: the fork inherits the half-built state no context pack can cheaply reconstruct, researches outside the executor's window, and returns a compressed answer while findings land on the blackboard. The authorization model is deliberate: **the root directive is the only channel** — executors never self-authorize forks. Standing autonomy was considered and rejected: the misjudgment cost is asymmetric (a wrongly self-served *plan-invalidating* discovery silently rots the frontier — the architecture's most expensive failure), escalations are the re-planning loop's richest sensor (self-service silences it and forfeits in-flight dedup), and conditional autonomy grants are precisely the prompt-carried protocol that decays — "always escalate" degrades into extra round-trips, "fork if five conditions hold" degrades into unrecorded side-research. The re-persona rule generalizes here into its final form: *a fork always wakes as its parent and must become its own role before acting* — a root fork wakes as an orchestrator forbidden to code, a lateral fork as a `junior_dev` forbidden to research. The depth invariant, stated precisely (a fork-dispatched executor is the *common* on-locus case, so "a fork never forks" would contradict the route): **fork authorization flows only from the root, and research forks are leaves** — `root → executor → researcher` is the maximum chain, each link root-authorized, the researcher terminal (it never forks or dispatches), and nothing anywhere forks without a directive. An unreported lateral fork at gate time is a gate failure. Revisit standing autonomy only with per-stream loci (a telemetry-gated grant decays less than a judged one) and dogfood evidence that root routing turns are an actual bottleneck.

## 11. Journal, export, import, and cross-host portability

### 11.1 Journal (the audit trail and WAL)

Every mutation appends one entry to `~/.braind/brains/<name>/journal/YYYY-MM.jsonl` **before** the Lance commit (§6). Entries are self-contained — they carry the full record state, not a diff — so the journal alone can rebuild a brain (vectors are recomputable).

```jsonc
{"seq": 4102, "ts": "2026-07-01T12:00:00Z", "op": "learn",     // learn|relearn|forget|purge|merge|compact|import|access
 "actor": {"host": "devbox-1", "session": "s_…", "agent": "claude-code", "job": null},
 "reason": "benchmarked fan-in variants for issue #42",
 "record": { /* …full record state after the op… */ },
 "prev_hash": "sha256:…", "hash": "sha256:…"}                   // hash chain → tamper-evident
```

`seq` is per-brain monotonic; the hash chain makes the audit log tamper-evident. `access` entries (read telemetry) go to a separate `access-YYYY-MM.jsonl` to keep the mutation log clean.

**Telemetry retention (decided):** read-side telemetry is not knowledge and doesn't get the audit treatment — the access log and query-miss log keep a 30-day rolling window, after which access entries compact into the per-record aggregates (`access_count`, `last_accessed_at`, `utility`) and are dropped. Neither log is exported; the mutation journal alone is the portable history.

### 11.2 Export

`export_brain` produces a self-contained directory:

```text
exports/perf-2026-07-01T12-00-00Z/
├── manifest.json      # brain name/scope, record count, encoder {model, revision, dim},
│                      # reranker id, journal head {seq, hash}, schema_version, host
├── records.jsonl      # every live record, full fidelity (no vectors — recomputable)
├── tombstones.jsonl   # tombstoned records (ids + final state), for merge correctness
├── journal/           # copied journal segments (complete history)
└── markdown/          # human-auditable view, one file per taxonomy topic (§3.3):
    ├── INDEX.md       # TOC with counts, staleness, confidence summaries
    └── tokio-channels.md   # records rendered as sections: title, body, evidence,
                            # confidence/verified badges, supersede-chain links
```

JSONL is the machine round-trip format; Markdown is the human audit surface (diff-able in PRs when project brains export into the repo). Both are regenerable from the journal, so "auditable files" (requirement 5) never drift from the store.

**Export policy (privacy boundary).** Hooks and the dream cycle mine *conversations* into records, and a repo-committed export is visible to everyone with repo access — a wider audience than the conversation had. So exports destined for a repo apply a policy filter: records whose evidence includes a transcript ref are **host-only by default** and excluded from `.braind/exports/` until a human (or the promotion rubric, which already requires project-independent evidence) marks them shareable. Full-fidelity exports of everything remain available for host-to-host transfer (`export_brain { audience: host }`); the repo just isn't the default audience for conversation-derived knowledge.

### 11.3 Import

`import_brain { path, mode }`:

- **merge** (default): union by record id. Conflict (same id, both modified since common journal ancestor) → keep newer `updated_at`, journal a `merge` entry recording the loser's state. Supersede chains from both sides are preserved; tombstones win over live records (a forget anywhere is a forget everywhere).
- **replace**: wipe and rebuild from the export.
- If `manifest.encoder != brain.encoder`, records are re-embedded with the local encoder (vectors never travel; the text is the source of truth). Import is idempotent — re-importing the same export is a no-op — so periodic import from a synced directory is a valid replication mode.

### 11.4 Cross-host

v1 keeps it deliberately simple: export/import over whatever transport you already have (git for project brains — exports committed in `.braind/exports/`; rsync/object storage for global brains). Because imports are idempotent merges keyed on ULIDs and journals are append-only, this converges (requirement 4's "eventual across brains/hosts"). A v2 `braind sync` peering protocol (journal-tail shipping between daemons) slots in behind the same merge semantics without format changes.

## 12. Lifecycle management (background agentic workflows)

### 12.1 Principle: server does mechanics, agents do judgment

Deciding whether two records are truly duplicates, whether an insight still holds, or how to summarize twenty episodes into one principle — that's LLM work. Finding candidates, holding locks, and applying mutations atomically — that's server work. The `maintenance` tool (§9) is the contract between them: `candidates` ops are cheap server-side queries (vector clusters, staleness scans); `apply` ops are validated batch mutations, journaled with `actor.job` set.

### 12.2 Scheduler

A tokio-based cron in braind (`[maintenance]` section of config) that fast-spawns short-lived agent processes on a cadence (requirement 9) — default runner is `claude -p "<job prompt>" --mcp-config <braind endpoint>` in headless mode; the runner command is configurable per job so any agent CLI works. Each job's prompt is a `skill` record fetched from the toolbox at spawn time (§10) — built-in defaults ship as the toolbox seed corpus, and jobs improve through the flywheel without redeploying braind. Guard rails: per-job wall-clock timeout, one concurrent job per brain (jobs take the same write path as everyone else, so MRSW is preserved), scoped auth tokens (§7.3), jitter to avoid thundering herds, and a `paused` flag per brain.

```toml
# ~/.braind/config.toml
[maintenance]
runner = ["claude", "-p", "{prompt}", "--permission-mode", "dontAsk"]

[maintenance.jobs.observe]    cadence = "hourly",  brains = "active-projects"
[maintenance.jobs.prune]      cadence = "daily",   brains = "*"
[maintenance.jobs.dedupe]     cadence = "daily",   brains = "*"
[maintenance.jobs.reground]   cadence = "weekly",  brains = "*"
[maintenance.jobs.synthesize] cadence = "weekly",  brains = "*"
[maintenance.jobs.deepen]     cadence = "daily",   brains = "active-projects"  # activity-gated
[maintenance.jobs.promote]    cadence = "weekly",  brains = "active-projects"  # §12.7
[maintenance.jobs.dream]      cadence = "nightly", brains = "active-today"     # §12.6
```

### 12.3 The seven atomic jobs

(The dream cycle, §12.6, is the eighth scheduler entry but not an eighth atomic job — it composes the jobs below over the day's transcripts.)

| Job | Candidates (server) | Judgment + apply (agent) |
|---|---|---|
| **observe** | Project-activity deltas since last run: git commits, merged PRs, CI/build/test outcomes, dependency bumps (raw deltas gathered by configured collectors) | Agent distills activity into `episode` records — what happened and why it matters — with evidence (commit SHAs, CI run ids) and topic tags. This is how brains keep abreast of active projects without anyone calling `/learn`; synthesize later compacts these episodes into durable insight |
| **prune** | `tier = learned` only — seed corpus is never pruned (§12.7). Score = f(age, access recency/count, utility, confidence, superseded, kind) below threshold; episodes older than TTL | Agent reviews the list, spares anything still load-bearing (referenced as evidence by, or the `links` target of, live records — §3.3), tombstones the rest with reasons |
| **dedupe** | Cosine-similarity clusters (≥ 0.92) among live records, per brain | Agent merges each cluster: best-of title/body, union of evidence/tags, `merge` op supersedes losers |
| **re-ground** | Records with `last_verified_at` older than policy, ordered by access_count | Agent re-checks evidence: do the file refs still exist at those paths (at current HEAD)? do commands still produce expected output (inside the §13.2 evidence sandbox)? do URLs still say what we claimed? → refresh `last_verified_at` + restore confidence, or decay confidence / relearn with corrections |
| **synthesize/compact** | Cohesive clusters of old episode/fact records (topic clusters with low recent access) | Agent writes one consolidated insight/procedure record superseding the members; originals tombstone; journal keeps everything |
| **deepen** | For active projects (commit/attach activity in last N days): high-access, low-coverage topics — frequent `think` queries whose top score was weak (server keeps a query-miss log) | Agent researches the gap (codebase + web), then `learn`s new well-evidenced records |
| **promote** | High-utility `learned` records in project/plan brains whose topic centroids match a global region's manifest (similarity + access/utility thresholds) | Agent judges each candidate against the promotion rubric (§12.7); for those that pass, `learn`s a copy into the target region with `promoted-from` evidence linking back to the original. Both sides journaled |

Confidence decays passively per kind (half-lives defined in the §3.3 type table — 90d for `fact`/`insight`, 120d for `procedure`, none for `decision`) so unverified knowledge sinks in ranking (§5.3) even between re-ground runs — staleness degrades gracefully rather than lying confidently.

### 12.4 Reporting

Each job run journals a summary entry and emits a Markdown report to `~/.braind/brains/<name>/reports/`, so `/brains status` can show "what maintenance did last night" and the human can audit (and revert via journal) anything a background agent decided.

### 12.5 Seeding protocol (bootstrapping new regions)

Cold start is the gap between "attach a region" and "instant domain expertise": `observe` and `deepen` grow brains from use, but a brand-new region needs a corpus before its first search. Seeding closes that gap. It is an **on-demand** agentic workflow (triggered by `/seed` or `brainctl seed`, run through the same runner machinery as §12.2, journaled as `actor.job = "seed:<flow>"`) with the same division of labor as §12.1 — mechanics are cheap and scripted, judgment is the agent's.

**Common protocol** (both flows):

1. **Target** — `create_brain` (or attach an existing thin one) and declare the seed scope: a topic outline for a domain region, or a repo root for a project brain.
2. **Assemble corpus** — flow-specific, below.
3. **Distill** — the seeding agent converts corpus units into atomic records: proper titles, kind classification (§3.3), topics/tags, and evidence with stable refs. Seeded records enter at moderate confidence (0.6–0.8) — they earn full confidence through re-ground, not by assertion. `learn`'s near-duplicate gate (§9) keeps a big corpus from ballooning into redundant records.
4. **Refresh the manifest** — synthesize the region manifest immediately (not waiting for the weekly job) so `suggest_brains` can route to the new region from day one.
5. **Report for audit** — a seed report (§12.4 format) lists record counts by kind and topic; the Markdown export view makes the whole seeded brain human-diff-able before it's trusted.
6. **Schedule first verification** — a one-shot re-ground pass runs shortly after seeding so weakly-grounded seeds surface early instead of lurking at 0.7 confidence for a week.

**Flow A — research seeding (NotebookLM MCP).** For domain regions (`gpu-perf`, `lancedb`, `rust-async`) or the research side of a project. The seeding agent drives a NotebookLM MCP server as its corpus tool:

1. Create a notebook named after the region.
2. Build the corpus: add sources — official docs, papers, blog posts, internal documents. NotebookLM handles ingestion and grounding.
3. Interrogate: generate a topic outline from the notebook, then ask grounded questions topic by topic; every answer comes back with source citations.
4. Distill each grounded answer into records. Evidence carries `{"type": "url"}` for the underlying sources plus `{"type": "notebook", "ref": "notebooklm://<notebook>/<source>"}` so re-ground can re-query the notebook (or fall back to the URL).
5. The notebook persists as the region's **research companion**: the `deepen` job (§12.3) can push new gap-questions into it and pull grounded answers back. The notebook is the corpus; braind is the memory.

NotebookLM MCP is a dependency of the *seeding agent* (client-side), never of braind — the daemon stays agent- and tool-agnostic, and any corpus tool with grounded citations can fill the same role.

**Seed-source lifecycle (decided):** re-ground verifies the *underlying URL first* and falls back to the notebook ref only when the URL is gone or paywalled — the web is the ground truth, the notebook is the curated copy. Notebooks stay linked to their region as research companions while `deepen` is still pulling from them; after a configurable quiet period (`[seed] notebook_idle = "60d"` with no deepen pulls) the link is marked dormant in the region manifest — kept for provenance, no longer consulted. And the corpus/record split: the notebook holds the *sources*, braind holds *distilled claims* — `import_corpus` is for sources that must be searchable offline, not a default.

**Flow B — codebase seeding (architecture archaeology).** For project brains over existing repos — a dedicated agent role that reads the codebase and seeds its architecture and flow into searchable knowledge:

1. **Inventory (mechanics):** build a repo map — workspace/module layout, dependency graph, entry points, public APIs, build/test/CI commands, git hot spots (churn × recency), notable PRs and ADRs.
2. **Explore (judgment):** the agent reads entry points and hot modules, traces the main data and control flows, extracts invariants and conventions, and mines git/PR history for the *why* behind major decisions.
3. **Seed by kind:** `decision` (architecture choices and their rationale), `procedure` (build/test/release/debug), `fact` (module responsibilities, data flow), `insight` (invariants, gotchas, perf cliffs) — every record evidenced with file refs pinned at the seeding commit SHA, so re-ground has something concrete to verify against future HEADs.
4. **Wire the flywheel:** register the repo as an active project so `observe` keeps the seeded picture current, and record the topics the agent found thin as initial query-miss entries so `deepen` starts where the archaeology ran out.

**Corpus utilities.** Raw corpus moves in and out of Lance directly, without an agent in the loop:

- `import_corpus` (tool) / `brainctl corpus import <brain> <paths|urls…>` — bulk-ingest sources (markdown, text, extracted PDF, URL lists, a NotebookLM notebook's sources): chunk per §3.2, embed, insert one record per source unit at `tier: seed`. Purely mechanical — a follow-up seed round (`distill: true`) refines raw chunks into atomic records where it's worth it; until then the raw corpus is still searchable.
- `export_brain { tier: seed }` / `brainctl corpus export` — the seed corpus as a portable unit (same §11.2 format, filtered), so a curated corpus can be replayed into a fresh brain on another host without re-collecting sources.

**Auto-seed on creation.** `create_brain` enqueues seeding automatically (opt out with `seed: false`; defaults under `[seed]` in config, e.g. `rounds = 3`) so every new brain hits the ground running instead of waiting for use to grow it. Rounds are coverage-driven: each round interrogates where the previous one was thin — after distill + manifest refresh, the server reports topic clusters with few records and dry-run query misses against the seed outline, and those gaps become the next round's questions. Rounds stop early when new-record yield falls below threshold (diminishing returns), and the final seed report shows per-round yield so a human can see how saturated the region is.

### 12.6 The dream cycle (nightly consolidation)

Hooks (§10.1) and `observe` (§12.3) capture knowledge as it happens; the **dream cycle** consolidates it with hindsight. Nightly, a dream job replays the day and does for the corpus what sleep does for memory — replay, expand, ground, defragment. One orchestrated run per touched brain-set, journaled as `actor.job = "dream"`, each phase reusing existing machinery:

1. **Replay** — assemble the day's raw material: session transcripts from configured collector paths (e.g. Claude Code's local transcript store), the day's journal deltas, and the query-miss log. Diff what *happened* against what was *harvested*: decisions, dead ends, and insights that appear in transcripts but never became records form the expansion queue.
2. **Expand** — mine the missed material into records (`episode`/`insight`/`decision`, with a transcript ref as provenance evidence), and chase the day's unanswered questions deepen-style while the context is warm enough for the research to land.
3. **Ground** — ground-truth validation of the day's intake: every record learned today (hook-harvested or dream-expanded) gets its first re-ground pass — file refs checked at HEAD, commands run, URLs fetched — so knowledge enters *verified*, not just remembered. Transcript claims that contradict existing records queue `relearn` corrections.
4. **Defragment** — hygiene over the day's touched regions: curate the taxonomy boundary (§3.3 — merge synonym tags, graduate recurring free tags into topics, retag their records), dedupe clusters formed today, synthesize episode sprawl into insights, re-score utility from the day's feedback, refresh region manifests. The corpus wakes up smaller, better organized, and more grounded than it went to sleep.
5. **Report** — the dream report (§12.4): what the day produced, what hooks missed and dream caught, what failed grounding, what was consolidated.

```toml
[maintenance.jobs.dream]
cadence     = "nightly"
brains      = "active-today"           # journal activity OR session attachment in the last 24h —
                                       # a session that wrote nothing is exactly the one dream must read
transcripts = ["~/.claude/projects"]   # collector paths; empty disables replay/expand
```

Transcripts are local files and dream runs locally like every job — nothing leaves the host. The §12.1 division of labor holds: the server assembles the day's materials as candidates, the agent judges what to keep, expand, or correct, the server applies. Dream doesn't replace the atomic jobs — prune and promote keep their own cadences — it's the nightly composition of harvest-completion, grounding, and defragmentation that keeps daily knowledge intake from accumulating as debt.

### 12.7 Tiers, aging, and cross-region promotion

Records live in one of two tiers (`tier` field, §3.2):

| Tier | Written by | Lifecycle |
|---|---|---|
| `seed` | `import_corpus`, seeding protocol (§12.5) | **Never pruned.** Still deduped, re-grounded, and supersedable — permanence of *presence*, not of truth: a seed record's confidence can decay to near-zero if re-ground keeps failing, sinking it in ranking, but it stays in the corpus as the region's foundation |
| `learned` | `learn`, `observe`, `deepen`, `promote`, dream expansion (§12.6), merges/syntheses over learned inputs (see tier inheritance below) | Ages out: records that aren't accessed or used lose ranking weight (recency decay + zero utility, §5.3) and eventually become prune candidates. Cohesive clusters get compacted by `synthesize` (knowledge distilled, originals tombstoned); stragglers get pruned outright |

**Tier inheritance:** merged and synthesized records inherit the *strongest* tier of their inputs — a dedupe or compaction over seed records produces a `seed`-tier result. Without this rule, hygiene would silently launder the seed corpus into prunable space: merge two seed records, the merged copy is `learned`, prune tombstones it later, and the "never pruned" guarantee is hollow. With it, hygiene can reorganize the seed corpus but never demote it.

Aging is driven by the use-metadata every record carries (§3.2): access recency and count, feedback-derived utility, confidence, and verification age. Nothing is deleted silently — prune and compact are journaled agent decisions over server-computed candidates, and tombstones keep the audit trail.

**Promotion** is how a generalizable insight born inside one project becomes shared expertise. It's LLM judgment over server mechanics, configured as a prompt plus explicit criteria:

```toml
[maintenance.jobs.promote]
cadence = "weekly"
brains  = "active-projects"
target_similarity = 0.55        # manifest-centroid gate (server-side candidate filter)
criteria = [
  "Generalizes beyond this repository (no project-specific paths, names, or constraints)",
  "Evidence is reproducible outside the project (public URL, standalone command, or general principle)",
  "Not already covered in the target region (run think against it before writing)",
  "Recently verified or confidence ≥ 0.7",
]
```

The server nominates candidates (high-utility `learned` records whose topic centroids score above `target_similarity` against a global region's manifest); the agent applies the rubric, rewrites the record to stand alone (stripping project context into the evidence trail), and `learn`s it into the target region with `promoted-from: [project:id]` evidence. A candidate with `requires` edges promotes as a unit: either its prerequisites pass the rubric too (promote the closure), get rewritten away (the dependency generalizes into the body), or the promotion is rejected — a global record must never depend on a project-local one. The original stays in the project brain, linked — promotion copies, it doesn't move. Promoted records enter the target as `learned`: they still have to earn their keep there through use, or age out like anything else.

**Plan-brain end-of-life (decided):** when a plan is marked complete, a one-shot `plan-complete` maintenance task runs synthesize over the plan brain with the *project brain* as the write target — durable insights, decisions, and procedures land in the project brain carrying `plan:<id>` provenance — then the plan brain is archived: read-only, dropped from auto-attach (§8.2), still in the registry and importable. Plans are working memory; the project brain is where their lessons live on.

## 13. Implementation plan

The phased execution plan — including the lead-agent/subagent orchestration model (spine work vs. delegable tickets) — lives in [PLAN.md](PLAN.md); the milestones below are the contract it fulfills.

### 13.1 Workspace layout (Rust)

```text
braind/
├── Cargo.toml                 # workspace
├── crates/
│   ├── brain-core/            # types, registry, Lance store, locks, journal, export/import
│   ├── brain-embed/           # Embedder/LateInteractionEncoder traits; candle impls (bge-m3,
│   │                          #   answerai-colbert); hf-hub download/pinning; batching service;
│   │                          #   MaxSim kernel; optional `ort` fallback feature
│   ├── braind/                # daemon binary: axum + rmcp streamable HTTP, session registry,
│   │                          #   MCP tools, scheduler, auth, metrics
│   └── brainctl/              # CLI: start/stop/status, brain CRUD, export/import, journal tools
├── skills/                    # toolbox seed corpus + thin slash-command stubs (§10) —
│                              #   playbooks live in the toolbox brain at runtime, not here
├── personas/                  # starter persona set: base roles + overlays, seeds the personas region (§10.2)
├── hooks/                     # plugin hook configs: SessionStart attach, Stop/PreCompact harvest (§10.1)
├── .claude-plugin/plugin.json
└── docs/DESIGN.md             # this document
```

Key dependencies: `lancedb`, `arrow`, `candle-core`/`candle-transformers`/`tokenizers`, `hf-hub`, `rmcp`, `axum`, `tokio`, `serde`, `ulid`, `tracing` (+ `ort`/`fastembed` behind a feature).

### 13.2 Security & ops notes

- Bind 127.0.0.1 only by default; bearer token (§7.3); 0600 perms on data dirs.
- Model downloads honor the host proxy; models are pinned by revision hash in config (supply-chain hygiene) and verified against hf-hub etags.
- `tracing` structured logs; Prometheus `/metrics`: per-tool latency, embed queue depth, per-brain sizes, maintenance outcomes.
- Failure degradation: if models fail to load, braind still serves — `learn` queues records with `vector = null` for later backfill, `think` falls back to BM25-style full-text search over Lance (marked `degraded: true` in responses) — a broken GPU never blocks writing knowledge down.
- **Evidence sandbox:** background jobs (re-ground, dream's ground phase) execute `command` evidence unattended in `dontAsk` mode — that must never become arbitrary code execution via a poisoned record. Commands run in a sandbox (fresh worktree, no network unless the evidence declares a URL check, CPU/time limits), and a **provenance gate** applies: a command is eligible for unattended re-runs only after it has succeeded at least once in an interactive session (recorded in the journal at learn/relearn time). New or edited command evidence that has never run interactively is verified passively (files/URLs only) and flagged in the job report for a human to bless.
- Export privacy boundary per §11.2: transcript-derived records are host-only by default; repo-committed exports carry only records marked shareable.

### 13.3 Milestones

| | Scope | Exit criteria |
|---|---|---|
| **M0** | Workspace scaffold, brain-core with typed record schema (§3.3 kinds + topics/tags + links), Lance store + journal + RwLock registry, brainctl create/list | round-trip a record via brainctl; journal replay rebuilds a brain |
| **M1** | brain-embed: bge-m3 dense on candle, ANN search; braind MCP server with learn/think/attach/list; result envelopes + budget_tokens + cursor paging (§5.6) | two concurrent Claude Code sessions share one brain with read-after-write; a think over an oversized corpus stays under its token budget and pages stably |
| **M2** | ColBERT write-time token vectors + MaxSim rerank; relearn/forget; `expand` + `within` scoped search (§5.6); toolbox region seeded from `skills/` + stub plugin + hooks (§10, §10.1; attach via explicit config until M3) | rerank measurably beats dense-only on a small eval set (`evals/` checked in); a session with zero manual skill invocations still attaches on start and enqueues a harvest on stop; a stub fetches its playbook from the toolbox and falls back to its embedded copy when the daemon is down |
| **M3** | Export/import (jsonl + markdown), merge semantics, project-brain auto-discovery, `.braind/` repo config | export on host A → import on host B → identical `think` results; SessionStart hook auto-discovers and attaches the project brain with no per-repo config |
| **M4** | Scheduler + all seven maintenance jobs with `claude -p` runner; feedback/suggest_brains + region manifests; registry expansion + auto-create (§8.5); reports; seeding protocol (§12.5: NotebookLM research flow + codebase archaeology flow, `/seed` skill, `import_corpus` + auto-seed rounds); dream cycle (§12.6); tiers + promotion (§12.7); personas region + `/dev` + plan decomposition into roles (§10.2) | a week of runs on a real project brain: observe keeps it current, prune/dedupe/synthesize journal entries are sensible, and `/think` measurably improves on week-old questions (flywheel evidence); a region seeded from a NotebookLM corpus and a repo seeded via archaeology both answer `/think` queries with cited evidence on day one; a project insight passes the promotion rubric and lands in a global region; a dream report shows transcript-mined records the hooks missed, grounded on entry |
| **M5** | Hardening: degraded modes, metrics, scoped tokens, docs; (stretch) `braind sync` peering | — |

## 14. Eval-gated decisions

Every previously-open design question now has a decision in the body of this document (telemetry retention → §11.1; plan-brain end-of-life → §12.7; seed-source lifecycle → §12.5; utility function → §5.3; typing and taxonomy → §3.3). What remains are decisions that *should not* be made on paper — each has a default that ships and an eval that can overturn it:

| Decision | Default that ships | Eval that overturns it |
|---|---|---|
| Chunking policy | recursive structure-aware, ~200–300 tokens, zero overlap (per [research/fragmentation.md](research/fragmentation.md) — findings pending verification) | M2 retrieval evals (Chroma token-level recall/precision/IoU methodology): confirm vs fixed-512-overlap baseline; test code-boundary splitting; test distill-time contextual enrichment |
| MaxSim implementation | in-process kernel over top-K | M2 build-time check: if the Lance crate's native multivector search is stable and at parity, use it (identical interface behind `Reranker` either way) |
| Cross-encoder in the `cpu` profile | off (on in `gpu`, §5.4) | M2 evals: does it earn its latency on CPU? |
| Ranking exploration | recency term only (§5.3) | M4 flywheel evals: if new records systematically can't displace high-utility incumbents, add an explicit exploration bonus |

## 15. Bus async injection (N1–N5, bus-async-injection branch)

Status: implemented behind `[bus] wake = off | seam | on` (default **on**
for real-verified adapters only — codex, supervised stream-json, and
muse with a live session target, §15.1).
Real-harness drill: `crates/braind/tests/wake_real_drill.rs` (ignored,
spawned drill sessions only). Frozen invariants hold throughout:
cursor advances only on an agent's explicit ack; per-tag total order;
blocker/delegation never silently dropped; trusted-local labels/roles are
provenance, never authority; one subscription namespace; MCP pull-only
sessions keep working.

### 15.1 Adapter matrix (fake = script harness, `crates/braind/tests/wake_n5_drill.rs`, `wake_n3.rs`, `crates/braind/src/wake.rs` tests)

| Adapter | Launch requirement | Fake drill | Real harness |
|---|---|---|---|
| codex | harness label `codex` + thread id | PASS: `codex queue --thread <id> --message <rendered> --resume`; warning+exit 0 = `unknown`, timeout = `unknown`, never auto-ack | PASS (2026-12-12, spawned drill thread only): `codex exec` thread, wake `accepted`, rollout contains the event id (turn observed), explicit ack via the shim session advanced the cursor — the woken agent's own ack is not proven (`wake_real_drill::real_codex_queue_wake`) |
| stream-json (agy/claude) | shim `--supervise` / `with_supervised_program`; harness-specific framing probed real: claude needs `--verbose`, agy needs `--print=` last and `{"event":"user",…}` input (claude shape is rejected by agy) | PASS: one NDJSON user line per event, outcome `accepted` | PASS (2026-12-12, spawned supervised sessions in scratch dirs): claude assistant turn + agy `agent_response` steps observed, wake `accepted`, explicit ack advanced the cursor (`real_claude_supervised_wake`, `real_agy_supervised_wake`). Caveat: the woken agents tried `think` against their inherited (owner) MCP config, not the drill daemon — their own ack is not proven; ack was verified through the shim session, as in the fake drill |
| muse | harness label `muse` + LIVE session target in `harness_session` (session UUID from `muse sessions --json` of a running interactive session; UUID-only — name targeting is not drill-verified) | PASS (unit): `muse session-message send --target <id> --json`; exit-0 non-`accepted` status = `unknown`, `target_gone` = `failed` | PASS (2026-12-17, spawned drill session only): live interactive muse (tmux, echo provider, scratch dir) registered in `muse sessions --json`, shim wake `accepted`, pane `Received message from external agent` + session transcript contains the event id (turn observed), explicit ack via the shim session advanced the cursor; after the session exits the same target returns `target_gone`/`target_not_found` -> `failed` (`wake_real_drill::real_muse_session_message_wake`). A completed `muse exec` id is NOT a live target. Caveat as elsewhere: woken agent's own ack not proven |
| seam (all, incl. interactive TUIs) | none | PASS: event buffered, outcome `deferred-to-seam`, digest rides next verb reply | n/a (fallback) |

Wake is at-least-once + explicit-ack settlement + bounded duplicate
suppression (A3): shim dedupes on `(source_incarnation, event_id)`;
adapters include `event_id` + `settlement_target` in the rendered wake and
never ack. Outcomes (`accepted | turn-started | queued | deferred-to-seam |
unknown | failed`) travel as a separate stream frame, are recorded in
daemon state (`wake_outcomes_for`), and share no storage with ack evidence
(A6/A8). The MCP surfaces (`bus op wake_diag`, roster wake/role fields)
exist in code but are not yet exercised by a drill cell — open gap §15.5.

### 15.2 Config

```toml
[bus]
wake = "on" # on (default) | off | seam
# Per-mode defaults under `on`: codex = wake, supervised agy/claude
# (stream-json) = wake, muse = wake with a live session target (seam
# without one), anything unverified = seam. Set wake = "off" or "seam"
# to disable globally.
```

Launch wiring for muse: the shim's `harness_session` label
(`--harness-session` / `BRAIND_SHIM_HARNESS_SESSION`) must carry the
live session's UUID as listed by `muse sessions --json`
(UUID-only; name targeting is not drill-verified) for the running
interactive session; that value is the
`MuseAdapter` `--target`. A stale/completed-exec id fails closed
(`failed`, protected pending retained), it does not fall back to seam.

`off`/`seam`: shim selects the seam adapter. `on`: adapter selected from
harness label + launch facts (`select_adapter`); unverified launches fall
back to seam (stderr note for agy/claude only today — a loud attach-time
notice for every unverified launch is an open gap, §15.5). Retention
reuses the frozen live window (90 days / 100,000 events per source, A7)
with no second cap. Age runs from admission to the log. An event a
durable consumer is owed (a retained, non-ended session or role
subscription, or a durable group) and whose checkpoint has not passed it
stays live past the age half. The count half bounds that hold: when it
forces an owed event out, the same transaction appends an overrun notice
(class `blocker`) to the log, addressed to the session, role or group
and naming the archived events. One notice is written per checkpoint
position; events forced out later from the same position are named by
the archive resync on the next inbox pull.

A checkpoint ahead of the log head (the log was restored from an older
copy, or lost its tail) is not caught up. Opening the brain lowers it to
the surviving head, so events appended at the reused seqs are delivered,
and the session's next pull is refused with a resync naming both
positions.

An archive resync counts as told only once the inbox pull or the pulled
digest has named the archived event ids (up to 100 per notice; the next
pull names the rest). The envelope digest and the event stream carry a
one-line pointer to the inbox; the stream replays past a gap it has
pointed at, but an ack cannot cross an archived event no pull has named.

### 15.3 Role lifecycle (A4)

Roles are opt-in explicit identities in host `registry.sqlite`
(`role_bindings` + `role_state`, registry v3): first live claim wins;
a second live claim refuses loudly naming the holder, owner may
force-reassign (`force_role`); reassignment bumps the monotonic
`claim_generation`, and wake routing checks it — a fenced old holder
receives digests but **no wake** (drill: `wake_n3.rs`). What is proven:
kill+resume with the same session id recovers unacked backlog under the
same role with no generation bump (drill cell 4, fake codex), and
cross-parent recovery — a new session id with empty launch subscriptions
inherits the role's subscriptions + cursor from `role_state`, receives
only the unacked remainder, and acks it (drill cell 4b); registry-level
cross-parent recovery is also unit-tested in `registry.rs`. Open gaps:
live heartbeat renewal does not yet call the generation-checked
`Registry::renew_role` (heartbeats extend the lease by agent, not by
generation), and no daemon test yet refuses a fenced holder's late ack
end-to-end (§15.5).

### 15.4 Delivery modes and failure semantics (A1/A2/A9–A12)

Target contract (A1/A2/A9–A12): broadcast and `group:<name>` obligations
on one event settle independently; a group has an immutable scope;
assignment is exactly-one and generation-fenced; ack settles the group
checkpoint, not the acker. **Implementation status:** wired end-to-end
in the daemon. Subscription syntax `group:<name>=<filter>[,<filter>...]`
(`;ephemeral` suffix for ephemeral) rides the existing subscription
surface (attach `agent.subscriptions`, bus `subscribe` op, Session
Register/Subscribe frames); legacy broadcast subscriptions are
unchanged. `brain_store::GroupRegistry` (one outstanding assignment
per group globally, stricter than the per-(group, source, incarnation)
contract) is held by `AppState`; its scope/checkpoint/generation state
persists in registry SQLite `group_state` (registry v4) via a CAS
publish and rehydrates on daemon restart (members re-join, leases are
volatile). The bus `ack` op and wire `AckFrame` carry
`settlement_target`/`assignment_generation`; a legacy event_ids-only
ack over a generation-sensitive group delivery refuses (A12). Inbox
pull and session-stream delivery perform assignment (exactly one live
assignee, lease+generation, A10 one-outstanding): the assignee's item/
frame names `group:<name>` + generation, non-assignees receive
nothing, so only the assignee's wake-eligible delivery can reach the
N3 WakeDispatcher. Daemon drill: `crates/braind/tests/group_wiring.rs`
(subscribe→publish→exactly-one assigned→stale-gen refusal→targeted ack
advances group cursor→restart persistence→next message; stream
assignee-only + WakeDispatcher dispatch).

An assignment is offered to one member at a time: the first live member
by name. When an assignment lapses (its lease runs out unsettled) or is
released (the assignee's agent ends), the pick moves to the next live
member after that one, wrapping round, and stays there until it lapses
in turn; a sole live member keeps being offered the event. A member
whose stream merely drops keeps its assignment until the lease runs out.
The pick is volatile like membership and leases.

A group checkpoint behind an archived event it owes cannot be settled
across it silently. The ack is refused with a resync that names the
archived events (up to 100 per refusal, oldest first) and, in the same
publish, moves the group checkpoint past exactly the ones named, short
of any owed event still live. Retrying the ack names the rest, then
settles. Members' pulls stop reporting what the group checkpoint has
passed. An archived event that only a group filter matches is owed to
the group, never to a member's own cursor, so one that is no group copy
(presence) raises no notice.

A group filter is one namespace over brain names and tags, so a member's
replay reaches back to the group checkpoint in every source its cursor
names, whether or not a brain of the filter's name exists. Delivery
re-checks names and tags per event, and what the member already settled
on its own cursor is not redelivered.

Failure semantics (proven where named): adapter exit 0 with a warning,
or timeout, is `unknown`, never success (`wake.rs` tests). Protected
events (blocker/delegation/owner_question/completion) are retained in
recoverable pending and retried on stream reconnect; a retry trigger on
every unknown/failed outcome is not yet wired. Chat shed under
bounded-queue pressure is counted (`wake_shared.dropped`) but that
counter is not yet surfaced in the seam digest. Supervised harness death
is detected by the separate exit monitor; events remain unacked.

### 15.5 Open gaps (named, not smoothed over)

1. Real-harness wake: codex + supervised agy/claude + muse (live
   interactive target) PASS with spawned drill sessions
   (`wake_real_drill.rs`, §15.1). Woken agents' own ack through their
   inherited MCP config is not proven (ack verified via the shim).
2. ~~Group runtime wiring + SQLite checkpoint persistence (§15.4).~~ Done: daemon group wiring + registry-v4 `group_state` persistence (`crates/braind/tests/group_wiring.rs`). ~~Remaining sub-gaps~~ Done: (a) group digest counts/previews are assignment-gated — `pull_digest`/`envelope_digest` filter group-only events through the read-only `GroupRegistry::peek_deliverable` (no claim, no settle; broadcast unaffected), so a non-assignee's digest never implies a handoff (`digest_is_assignment_gated_while_broadcast_counts`); (b) `last_settled` persists in registry-v4 `group_state.last_settled_json` (nullable within-v4 column, added on open when missing; NULL on pre-existing rows keeps the old behaviour), `GroupSnapshot`/`restore` round-trips it, and a post-restart replay of the settled ack is an idempotent no-op via the persisted shortcut while a stale generation still refuses (`settled_ack_replay_after_restart_is_idempotent_via_persisted_last_settled`, store `n1_last_settled_survives_snapshot_restore_and_replays`, registry `group_last_settled_persists_and_old_v4_rows_stay_compatible`).
3. Generation-checked heartbeat renewal (`renew_role`) and fenced
   late-ack refusal through the daemon (§15.3).
4. `wake_diag` / roster wake surfaces exercised by a drill; dropped-chat
   counter surfaced in the digest; unknown-outcome retry trigger; loud
   attach-time seam-fallback notice for every unverified launch (§15.2).
5. `BRAIND_SHIM_SESSION_ID` is not propagated to the supervised child
   by `spawn_supervised`, so supervised shared-session MCP settlement
   is not drill-verified.
6. ~~A7 retention helpers not wired into archival / cap-overrun
   notice.~~ Done: the daemon's sweep holds durable checkpoints and
   appends the overrun notice (§15.2).

MQTT (N4): rumqttd is rejected as core and deferred as an edge bridge —
decision record `plan/braind-next:01M9MK0PCPSR7FT6N8JZ0NNA4B` (spike
under `spikes/n4-rumqttd/`, marked for deletion).

## Appendix A — example flows

**Learn** (session S, project brain P attached, write target P): `/learn "tokio mpsc beats crossbeam for fan-in …"` → skill distills record + evidence → `learn` tool → dup check (cosine 0.97 vs r_123? → suggest relearn) → embed dense + ColBERT → journal append (fsync) → Lance insert commit → `{id}` → skill confirms with citation.

**Think** (same host, different session, immediately after): `/think "which channel impl for fan-in?"` → `think` → ANN top-100 across {P, perf} → MaxSim rerank → the record just learned ranks #1 (read-after-write, §6) → skill answers with `[project:01J9Z…]` citation and its evidence.

**Nightly re-ground on perf**: scheduler → `claude -p` with scoped token → `maintenance {op: candidates, task: reground}` → agent re-runs `cargo bench --bench fanin` → 1.4x still holds → `maintenance {op: apply}` refreshes `last_verified_at`, restores confidence 0.9 → journal + report.

**Dependency hop (cross-domain)**: `/think "SQL to sum slice durations per thread in this trace"` → hit in the `tracing` region: `procedure` "querying slice tables with PerfettoSQL" → its envelope carries `links: requires → perfetto:01J9X2… ("track_event config that populates slice tables")` → `expand {id, view: dependencies}` returns the config `fact` alongside — or, if the `perfetto` brain isn't attached, an unresolved lead naming it → agent attaches (§8.5 level 1) and re-expands → answer includes both the query *and* the config that makes its data exist, each cited.
