# Handoff — braind three-plan orchestration (updated 2026-12-03)

You are picking up a `/dev orchestrator` session. The 2026-11-27
pause state below was RESUMED 2026-12-02 and driven through four
more waves; the "State of main" section is the current truth.
Read this file first, then follow the pointers into the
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

## State of main (2026-12-03)

Everything below is merged to `main` and pushed. Last integrated
gate: `cargo test --workspace --features grpc` 514 passed /
0 failed, fmt clean, all client shell suites green. Plan items
stay `in_progress` until their Codex re-checks pass (reviews are
deferred by owner quota direction — ledger records:
`plan/braind-next:01M8TYJDDE22P7ZEKXVF277Y6V`,
`plan/braind-hooks:01M8TYJDZX4ZT8D61TJNSBBS9Q`).

Implemented on main, by plan:

- **Bus**: registry R1–R4 (17–20), event log E1–E5 (21/25/26/34/35:
  store, cursor/ack, outbox, caps/archive/resync, inbox+digest
  with the 1,000-chat think-identity gate), dockets D1–D3
  (27/36/39: schema, claim CAS/gates, space/bundle closeout),
  message classes M1–M3 (40–42: `bus` verb — the ratified 12th —
  chat/blocker/owner_question/resolve/pin-as-decision/delegate).
  M4 (43, presence_delta + integration gate) in flight.
- **Transport**: T0/T1 dual-serve, T2a–T2d shim + durable
  receipts + parent-key resume + real-shim G1 transcript gate,
  T3a–T3d Session stream (daemon service, shim client with
  content[1] digest, legacy /mcp parity), T4a–T4c provenance +
  restore-status + restart matrix. T5 decomposed (51–61):
  preflight (51) and muse dry-run (52) done; live flips are
  owner-gated per harness (53/55/57/59). `/mcp` removal (T6,
  item 14) only after the soak gate (61).
- **Presentation (epic 15)**: decomposed into P1–P7 (44–50);
  P1 renderer+clamp, P2 muse, P3 Muse, P4 codex, P5 agy,
  P6 owner-inbox proofs merged. P7 (owner-gate evidence matrix)
  in flight. Ratified: `plan/braind-next:01M8W8Y95F1EPVNGZ1M5PBZJFS`
  (daemon-free pointers, envelope-only clamp, brains-shim).
- **Hooks**: global AGENTS live; BRAIND.md draft + installer
  mechanics (item 6 remainder, NOT live-published); persona
  stanza drafts (item 7, not applied); Muse lifecycle hooks,
  Claude SessionStart/Stop/compact-observe (default-off where
  proven-risky), Codex skills/SessionStart/C3 agent/C6 staged
  installer/C7 protocol, Agy skills/S1/Stop/installer/AGENTS
  snippet, S5/S6 dispatch+planning-exit. Deferred-review audit
  (2026-12-02) found all pre-pause findings closed on main
  except two residuals, both fixed (`bad195a`); b55f's 11 C6
  findings fixed test-first (`07414d0`).

Still OWNER-GATED (do not cross without the owner):
hooks item 14 (schema proposal, PreCompact strength, per-prompt
tier, first-slice live adoption — gates BRAIND.md/persona
publication, KB pilot item 11, live smoke items 34/36, final
acceptance 13/16); T5 live flips + soak window; T6 `/mcp`
removal; formal Codex re-reviews for every in_progress item.

Environment note (2026-12-03): the systemd user manager died
under build load and took the braind service with it; the daemon
was restarted detached (`setsid`, same ExecStart/env, log at
`/tmp/braind-daemon.log`) and is listening on 127.0.0.1:27246.
It is NOT under systemd until the user session recovers.

## Next steps (in order)

1. Land M4 (43) + P7 (50); run the integrated gate; close epics
   whose frontier tasks are all merged (orchestrator call, on
   M4's evidence record).
2. Owner decisions: hooks item 14 forks; T5 first live flip
   (item 53, incl. soak window); when reviewer quota returns,
   run the deferred re-checks in the two ledger records and
   close items only on ready verdicts.
3. Owner steers still binding: trusted-local (no security
   theatre), liberal breadcrumb capture trusting embeddings,
   partition for term overloading, silent persona adoption with
   orchestrator-owned persona updates, rare hooks only,
   Muse live Stop stays disabled until its gate passes.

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
