# Frozen eval fixture corpus

This is a checked-in **snapshot** of the live corpus (`skills/`, `skills/jobs/`,
`personas/`) and its query set (`evals/queries.jsonl`), used by the
retrieval-**code** gate:

```
cargo run -p brain-evals -- --fixtures --gate <floor>
```

The default `brain-evals` run loads the *live* corpus, so a prompt edit legitimately
moves nDCG — it is **not** a content-independent floor. This snapshot is deliberately
frozen so the retrieval-code gate (embedding / chunking / ranking changes) stays stable
regardless of edits to the live prompts. The overseer uses `--fixtures` for its hard
retrieval floor; the live corpus is only informational (WARN) for prompt candidates.

Do not regenerate this on every prompt edit — that would defeat its purpose. Refresh it
only on a deliberate re-baseline of the retrieval code, in its own commit.
