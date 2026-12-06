# Firing Baseline (R1 v1.3, repo copy)

Durable home of the frozen firing-baseline probe. `probe.py`, `METHOD.md`
and `agy_v1_roster.json` are byte-verbatim copies of the v1.3 artifacts
formerly only in `/tmp/firing-baseline-v13`
(probe sha256 `d4a100b523c71bcb6a9b98b17541626d6a76a1d0c5b4016cc38616fa2d700ddd`,
METHOD sha256 `d15cbcdce9f8157361d81283cf90bab18947c8e947b48bb0eeebbc86ee5493b2`).
`test_probe.py` is verbatim except its trailing blank line, removed at the
item-21 gate on current main so `git diff --check` is clean (no content
change; 49 tests pass before and after). `counts.json` is a generated
probe output (it embeds `generated_at` and absolute probe/roster paths),
so it is not committed; the v1.3 reference is
`/tmp/firing-baseline-v13/counts.json` sha256
`76d536a3bc2d2e35d89ac31a7995892745fffb519fc20bed4ff27801ff465359`.
Do not edit the frozen files here; a method change is a new version under
`METHOD.md` addendum rules with tests first.

Frozen-window rerun (2026-11-27, item 21): reproduces v1.3 Codex counts
exactly (eligible 333, discovery-adjusted T 34.5%, think-anywhere 99.1%,
L_proxy 0.6%, Z 0.9%). Drift vs the v1.3 file falls in three classes
(corrected 2026-11-27 after review `codex-20261127-182803-4139`):
windowed `verb_totals_eligible` from in-window sessions still appending
(morning rerun 2026-11-27: think +4, learn +3, state +4); scan-wide
`top_tool_names`, counted over all parsed sessions before the window
filter but AFTER each scanner's own prefilter — Codex skips
out-of-window timestamped filenames before parsing, so its morning
change (`exec_command` 161991 → 162118) is changed contents within the
same 475-session cohort, while Muse (`scan_muse`, no filename or
mtime prefilter over its `session.jsonl` files) parses post-window sessions
(evening gate: +117 post-window Muse sessions, 6435 calls); and live audit metadata
(`generated_at`, paths, empty-brain catalog, Agy reconciliation). See
`codex-matched/PROTOCOL.md`.

Rerun:

```sh
python3 -m unittest test_probe          # 49 tests
python3 probe.py --start 2026-10-28T00:00:00Z --end 2026-11-27T00:00:00Z --out /tmp/firing-baseline-rerun
```

`codex-matched/` holds the predeclared Codex matched-task regression
protocol (item 21, `PROTOCOL.md` incl. Amendment 10), its frozen tasks
(`tasks/`, `tasks-manifest.json`), `pinned-before-inputs.json`, and
BEFORE results (`RESULTS-before.md`). The matched-task runner is the
Rust binary in `crates/brain-evals`:

```sh
cargo run -p brain-evals --bin codex-matched -- prepare --scratch DIR
cargo run -p brain-evals --bin codex-matched -- execute --scratch DIR
cargo run -p brain-evals --bin codex-matched -- report --scratch DIR
```
