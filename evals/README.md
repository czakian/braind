# braind retrieval evals

Methodology per the Chroma report (docs/research/fragmentation.md, source [2]/[5]):
**token-level recall / precision / IoU over LLM-generated queries with
annotated relevant spans**, so chunkers and retrieval configs are comparable
independent of any generator LLM.

## What's here now (M2 skeleton)

- The pipeline-shape tests live in `crates/brain-embed/tests/retrieval.rs` —
  including the rerank-vs-dense separation case that seeds this set.
- `queries.jsonl` (grows over time): one line per case —
  `{"query", "corpus": [{"title","body"}...], "relevant": ["substring span", ...]}`.

## Gates this set decides (DESIGN §14)

1. Chunking policy: recursive ~200–300/0-overlap default vs fixed-512-overlap
   baseline vs code-boundary splitting vs distill-time contextual enrichment.
2. MaxSim: in-process kernel vs Lance-native (when the `lance` feature lands).
3. Cross-encoder in the `cpu` profile.
4. Ranking exploration: do new records displace high-utility incumbents?

Run: `cargo test -p brain-embed` (pipeline shape); the scored harness over
`queries.jsonl` lands with the real encoders (PLAN 2.2–2.3), since scores
against the hash embedder measure the pipeline, not the models.
