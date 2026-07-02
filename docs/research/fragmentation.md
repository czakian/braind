# Fragmentation research: chunking for braind's retrieval pipeline

**Status: UNVERIFIED.** The deep-research harness completed its search/fetch/extract phases (5 angles, 9 sources fetched, 34 claims extracted, top 25 selected), but all 75 adversarial verification votes failed on an API session rate limit. The claims below are as-extracted from their sources — internally consistent across independent sources, but not yet adversarially verified. Re-run verification by resuming workflow run `wf_35abf4ff-c68` (cached agents replay; only verifiers execute).

**Question:** how should braind split heterogeneous knowledge (papers/PDFs, markdown, code, conversation-derived notes) into consumable, logical fragments for dense + ColBERT two-stage retrieval, consumed by context-limited agents reading envelopes?

## Sources

1. *Is Semantic Chunking Worth the Computational Cost?* — [arXiv:2410.13070](https://arxiv.org/abs/2410.13070)
2. *Evaluating Chunking Strategies for Retrieval* — Chroma Technical Report — [trychroma.com/research/evaluating-chunking](https://www.trychroma.com/research/evaluating-chunking)
3. Contextual retrieval vs. late chunking head-to-head — [arXiv:2504.19754](https://arxiv.org/abs/2504.19754)
4. End-to-end chunking/overlap/context-budget study (SPLADE + Mistral-8B on NQ) — [arXiv:2601.14123](https://arxiv.org/html/2601.14123v1)
5. `chunking_evaluation` harness (Chroma report's open-source eval) — [github.com/brandonstarxel/chunking_evaluation](https://github.com/brandonstarxel/chunking_evaluation)
6. Jina-ColBERT-v2 paper — [arXiv:2408.16672](https://arxiv.org/pdf/2408.16672)
7. Late chunking explainer + benchmarks — [weaviate.io/blog/late-chunking](https://weaviate.io/blog/late-chunking)

## Findings by theme (unverified)

### Chunk size and overlap — the headline result

- Chunking choice matters: best-vs-worst strategies differ by up to **9 points of token-level recall** [2].
- A **simple recursive structure-aware splitter at ~200 tokens with no overlap** is consistently high-performing across all metrics, beating more complex defaults [2]. On realistic datasets, fixed ~200-word chunks matched or beat semantic chunkers [1].
- **Overlap provides no measurable quality benefit** while increasing indexing cost [4]; large-chunk + heavy-overlap configs (800/400) were the *worst* tested — lowest precision/IoU [2].
- ⇒ braind's original ~512-token-with-overlap default was wrong on both counts.

### Semantic chunking — not worth it

- Semantic (embedding-breakpoint/cluster) chunkers top leaderboards only **marginally** (recall 0.919 vs 0.913 vs strong simple baselines) and their compute cost is not justified by consistent gains [1][2].
- Their advantage appears mainly on **artificially stitched** high-topic-diversity documents and diminishes on real ones [1].
- Sentence-boundary chunking matched semantic chunking's QA quality up to ~5k-token context budgets at a fraction of the cost [4].
- A strong downstream LLM compensates for chunking imperfections — differences shrink end-to-end [1]; braind additionally has a ColBERT rerank stage in between.

### Late chunking — skip for v1

- Requires a long-context, **mean-pooling** embedding model emitting token-level representations [7]. Efficacy is dataset- and model-dependent: early chunking *beat* it on MSMarco/Stella-V5 [3]. Its advantage grows with document length [7].
- Storage-neutral vs naive chunking (~1/500th of unpooled late-interaction storage) [7] — but braind already pays for ColBERT token vectors, which capture token-level context through a different mechanism.

### Contextual enrichment (Anthropic-style) — reserve for distill time

- Contextualized chunks beat late chunking on retrieval quality (coherence/relevance/completeness), at substantially higher write-time compute [3]; with rank fusion it also won on NFCorpus [3].
- ⇒ braind's seed-round **distill** step already runs an LLM per corpus unit; folding context-prepending into distillation gets the quality where it matters without imposing LLM cost on bulk `import_corpus`.

### Late-interaction sizing

- `jina-colbert-v2` accepts 8,192-token documents (12,288 via RoPE scaling), queries capped at 32 tokens — chunk size is **not** encoder-limited on the gpu profile; choose it for retrieval quality and context budgets [6]. Classic BERT-based ColBERT models (cpu profile) remain ~512-token bounded.

### Consumer-side budget

- A "**context cliff**": end-to-end answer quality *degrades* once retrieved context exceeds ~2.5k tokens in [4]'s setup — envelope budgets should be tuned, not maximized. Directly supports §5.6's `budget_tokens` design; the 4k default should be an eval knob.

### Eval methodology

- Adopt the Chroma report's **token-level recall / precision / IoU over LLM-generated queries with annotated relevant spans** [2][5] — chunker-comparable independent of the generator LLM. The `chunking_evaluation` package is the reference implementation to mirror in `evals/`.

## Provisional recommendation for braind (pending verification)

Tiered by content type, implemented behind the single `Chunker` seam (PLAN ticket 2.8):

1. **Source documents (markdown/HTML/PDF-extracted):** recursive structure-aware splitting (headings → paragraphs → sentences) targeting **~200–300 tokens, zero overlap**, each chunk carrying index + heading breadcrumb (unchanged). Keep the outline/expand model (§5.6) — it delivers small-to-big benefits without RAPTOR machinery.
2. **Atomic records (fact/insight/decision/…):** no chunking — the §3.3 kind contracts already enforce proposition-style atomicity at write time. This *is* proposition chunking, done by the distilling agent.
3. **Code:** structure-aware at function/impl-block boundaries (evidence thinner here; flagged for the M2 eval to test against the text defaults).
4. **Contextual enrichment:** distill-time only (seed rounds prepend a 1–2 sentence document-context line to high-value chunks); never on bulk import.
5. **No semantic chunking, no late chunking** in v1; both remain overturnable by the M2 eval if the checked-in benchmark disagrees.
6. **Envelope budget default** becomes an eval knob with the context cliff in mind (test 2.5k vs 4k).

## Follow-ups

- Re-run the verification phase after the rate-limit window resets (resume `wf_35abf4ff-c68`).
- Build the M2 eval per the Chroma methodology before locking any of this in — every recommendation above is deliberately cheap to reverse behind the `Chunker` trait.
