# Handoff — braind three-plan orchestration (2026-11-27)

You are picking up a `/dev orchestrator` session that was paused at the
owner's request after merging every in-flight worktree stack to `main`
and pushing. Read this file first, then follow the pointers into the
two plan brains. Do not re-derive state from old session transcripts.

## The three parallel plans (do not confuse them)

There are THREE concurrent plans, tracked in TWO plan brains:

| # | Plan | Plan brain | Stage branch | Scope |
|---|------|-----------|--------------|-------|
| 1 | Hooks / directives / personas / breadcrumbs | `plan/braind-hooks` | `stage/braind-hooks` | Make existing braind verbs, personas and KBs actually fire across muse, claude, codex, agy via rare lifecycle seams, AGENTS layers, skill stubs, calibrated breadcrumbs. |
| 2 | Coordination bus | `plan/braind-next` (bus items) | `stage/braind-bus` | Registry/presence, per-space event log, cursors, outbox, dockets, message classes. Trusted-local: labels are addressing/provenance only, NO identity/auth/token/confidentiality machinery. |
| 3 | Pure-Rust gRPC transport | `plan/braind-next` (transport items) | `stage/braind-grpc` | tonic/prost front-end, `braind shim`, receipts, session stream, provenance, per-harness migration, eventual `/mcp` retirement only after the G6 soak gate. |

Plans 2 and 3 were designed to interlock (bus feeds the session
stream) but are sequenced independently; plan 1 is the fine-tuning
stage that was supposed to land first and is the least complete.

Session conventions (mandatory): mount brains with
`attach {brains:["plan/braind-next","plan/braind-hooks","braind","toolbox","personas","skills/"]}`
(or pass explicit `brains`/`brain` on every call), dispatch sub-agents
by `brain + item id` only, keep each stage on its own
branch/worktree, TDD for builders, `/codex-review` per milestone
after plan/brain write-backs, and clean each worktree's `target/`
when its stack lands (disk filled once already — see Hygiene).

## Where instructions come from

- Global AGENTS (canonical, version-controlled): repo-root
  `AGENTS.md`, installed by `install.sh` to `~/.agents/AGENTS.md`.
  Harness links: `~/.claude/CLAUDE.md` (Muse + Claude loader),
  `~/.codex/AGENTS.md`, `~/.gemini/config/AGENTS.md` — all symlinks
  to the stable file. Installed and verified live 2026-11-27.
- User-scope rules also load from `~/.claude/CLAUDE.md` (the symlink
  above) in Muse sessions.

## State of main at pause

Everything below is merged to `main` and pushed. Items marked
READY passed a Codex ready verdict before merge; items marked
DEBT were merged at the owner's direction without a final ready
verdict — their re-checks are owed first on resume (see ledger).

Merged and CLOSED (ready verdicts): hooks item 27 (Codex S1),
item 25 (Agy S1, amended PONG criterion recorded), items 3/5
(R1/R3 research), item 28 (C5a spike), item 31 (dropped, floor);
next item 21 (E1 event store), item 18 (registry R2), item 24
(provenance), item 23 (T3a stream seam). Global AGENTS install
is merged and live (item 6 stays open only for its BRAIND.md and
project-directive parts).

Merged WITH REVIEW DEBT (in_progress in the ledgers; the next
session must run these re-checks before closing anything):

| Item | Stack tip merged | Owed |
|------|------------------|------|
| next 25 E2 cursor/ack | `3c486af` | review `b149` turn-3 recheck |
| next 20 R4 resume | `9704179` | review `675e` turn-2 recheck |
| next 22 T2a shim | `737c4bc` | fresh Codex review (never requested) |
| next 26 E3 outbox | `0acdaac` | review `9605` turn-2 recheck |
| hooks 29 Agy Stop | `e67d37f` | review `bac1` turn-5 recheck |
| hooks 18 Muse hooks | `c97c628` | fresh review (74cd thread exhausted at turn 8; 7e30 at turn 4) |
| hooks 21 Codex C7 | `3dbb184` | review `4139` turn-2 recheck |
| hooks 33 Codex C6 | `f0b3fbc` | parse review `b55f` turn-1 verdict first |

Ledger records: `plan/braind-next:01M8TYJDDE22P7ZEKXVF277Y6V`,
`plan/braind-hooks:01M8TYJDZX4ZT8D61TJNSBBS9Q`.

Integrated verification at pause (this session, on merged main):
`cargo test --workspace --features grpc` green — 395 passed,
0 failed, 1 ignored; `cargo fmt --check` clean; shell suites
green (agy 27, claude-code 25, codex 18, muse 65,
agents installer 276). One merge defect was found and fixed at
pause: a truncated `assert_eq!` in the item-20 retention test
in `crates/braind/src/state.rs` (missing `);`) — the per-stack
gates had not recompiled that test after the E3 union merge.
Three stranded dirty worktree diffs (superseded sibling stacks:
E3 `8df2f47`, T3a `ff20a10`, R4 `62930b7`) were preserved as
patches under `/tmp/stranded-*.patch` before worktree removal;
they are NOT on main and are believed fully superseded by the
merged stacks — diff before resurrecting anything from them.

## Next steps on resume (in order)

1. Run the deferred re-checks in the ledger table above (parse
   `b55f` turn 1 first). Fix findings TDD-first, re-check, only
   then close those items. Keep at least six native sub-agents
   busy; dispatch by `brain + item id` with explicit brains.
2. Bus/transport frontier after the debt clears: E4 (item 34),
   E5 (item 35), D1-D3 dockets (items 27/36/39), T2b receipts
   (item 28), T2c shim resume (item 29, reuses item-20 keying),
   T3b stream service (item 30), T4b/T4c (items 31/38), then
   epics 13/15 and T5/T6. Legacy `/mcp` dual-serve is removed
   ONLY after the G6 soak gate.
3. Hooks frontier: item 14 is the OWNER GATE — schema proposal,
   PreCompact strength, per-prompt tier, first-slice live
   adoption. Nothing goes live (hooks publication, KB pilot
   item 11, first-slice items 6/7 remainders) without it. Then
   items 30/32/34/35/36 (Agy installer, AGENTS proof, live
   smoke, adversarial gate, Codex canary), Claude item 8, and
   final acceptance item 16.
4. Owner steers already given and still binding: trusted-local
   (no security theatre), liberal breadcrumb capture trusting
   embeddings, partition for term overloading (share broadly
   useful KBs), silent persona adoption with orchestrator-owned
   persona updates, rare hooks only (no per-tool/per-prompt
   blanket hooks), Muse live Stop stays disabled until its
   gate passes.

## Hygiene (learned the hard way)

- Worktrees: at pause all subagent worktrees were removed; only
  the root checkout remains. Stage branch refs
  (`stage/braind-bus`, `stage/braind-grpc`, `stage/braind-hooks`)
  were fast-forwarded to the merged `main` tip before removal;
  recreate worktrees from them as needed.
- Every agent worktree that runs cargo creates a multi-GB
  `target/`. Use one shared `CARGO_TARGET_DIR` on disk (not
  `/tmp` tmpfs — 16G quota) and delete it after gates; require
  sub-agents to `cargo clean` before their final message.
- `/tmp` also holds review request/result JSONs and probe
  artifacts (`/tmp/firing-baseline-v13`, `/tmp/agy*`,
  `/tmp/codex-before-item21`); the repo copies under
  `evals/firing-baseline/` are the durable ones.
- Codex review runner: `~/.agents/review/agent-review`
  (`start`/`reply --detach`, then `wait`, parse with
  `show --json`). Threads cap at 8 turns; start a fresh thread
  and cite the old one instead of replying past the cap.
