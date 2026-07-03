# Evidence base for the agentic loop (July 2026)

Research digests behind the `/agentic` architecture decisions: hybrid-frontier
planning, interface contracts as records, the advisory focus guard, and the
escalate→investigate→resume protocol. Four parallel sweeps: blackboard
architectures, agent memory & context isolation, planning-as-search/DP, and
embedding drift detection.

## Decisions this evidence backs

1. **Hybrid frontier over full upfront DAG or pure next-step planning.**
   Only ~12–35% of autonomous LLM plans survive execution untouched
   (LLM-Modulo/PlanBench, Kambhampati et al., ICML 2024, arXiv:2402.01817);
   as-needed decomposition beats static by up to +28% (ADaPT, NAACL 2024,
   arXiv:2311.05772). But upfront planning is ~5× cheaper where steps are
   predictable (ReWOO, arXiv:2305.18323), and expensive tree search is mostly
   recoverable by disciplined single-pass structure (AoT, arXiv:2308.10379:
   71% vs ToT's 69% on Game of 24 at ~1% of the queries). So: pin the stable
   spine (charter, boundaries, contracts) upfront; pack only the frontier;
   decompose epics lazily; verify externally at every step (the commit-hook
   review gate is the sound verifier LLM-Modulo demands — never
   self-verification).

2. **The plan brain as memo table.** Memoized subproblem reuse compounds:
   Voyager's ablation without its skill library never reaches late-game
   milestones (arXiv:2305.16291); Agent Workflow Memory +12pts on WebArena
   with sub-task-granularity memoization (arXiv:2409.07429); cached concrete
   artifacts beat abstract lessons (ExpeL, arXiv:2308.10144). Everything
   successful is keyed by semantic similarity and memoized at subproblem
   granularity — which is what done-phase records + learned gotchas in a
   vector-searchable plan brain are.

3. **Interface contracts as first-class records, pinned before parallel
   dispatch.** Multi-agent *coding* failures are dominated by interface
   mismatch: ChatDev's failure breakdown is ~80% interface-class
   (ModuleNotFound 45.8% + method-not-implemented 34.9%, arXiv:2307.07924);
   MAST attributes 31.9% of multi-agent failures to inter-agent misalignment
   (arXiv:2503.13657); Cognition's "Don't Build Multi-Agents" (2025) names
   the mechanism — actions carry implicit decisions, and parallel agents make
   conflicting ones. Anthropic's multi-agent win (+90% over single-agent) was
   breadth-first research, not shared-state coding. Read-after-write
   blackboard visibility + contracts are the specific mitigations.

4. **Focus guard: rank-based, advisory, persona-enforced.** Absolute cosine
   thresholds are uncalibratable — embedding anisotropy miscalibrates raw
   cosine (Steck et al., arXiv:2403.05440; arXiv:2601.16907), scores aren't
   comparable across queries/corpora (QPP literature), and production routers
   re-sweep thresholds on every model change (vLLM semantic router,
   arXiv:2603.04444). What works: relative margins across candidate
   destinations, banded soft/hard policies, and logging every decision for
   calibration (ZEDD's GMM calibration, arXiv:2601.12359; semantic-router's
   per-route tuned thresholds). Hence `think {focus}` reports rank
   (`leading`/`trailing`/`absent`) + margin and never gates; the escalation
   policy lives in the persona. Moving-centroid prior art: OLINDDA's
   centroid-of-centroids novelty detection; known failure mode: a centroid
   that absorbs everything the agent touches masks the drift it should
   detect — anchor on the context pack.

5. **Escalate→investigate→resume.** Context degradation is monotonic even far
   below advertised windows — all 18 frontier models decline as input grows;
   effective budget ≈ 25–30% of nominal (Chroma "Context Rot", 2025); ~30%+
   drop mid-context (Lost in the Middle, arXiv:2307.03172); RULER
   (arXiv:2404.06654). Irrelevant-but-plausible content is *actively* harmful
   — error rates follow a power law in distractor count (GSM-IC/GSM-DC).
   Orchestrator-worker with ~1–2k-token compressed returns is Anthropic's
   published prescription (multi-agent research system + context-engineering
   posts, 2025). The resume-and-retrieve leg is novel: shipped systems
   (Claude Code teams, LangGraph interrupts, Swarm handoffs, Hindsight) all
   push context into fresh prompts; nobody resumes a suspended agent to
   *retrieve* from shared memory. Treat it as an experiment: resume with a
   compressed pointer (summary + refs), pull detail via retrieval.

6. **Blackboard lessons (40 years).** What survives from Hearsay-II/BB1
   (Erman et al., ACM Comp. Surveys 1980; Hayes-Roth, AIJ 1985): control on
   the blackboard — scheduling/escalation decisions as inspectable records,
   not hidden session state; levels of abstraction; provenance + supersession
   so stale hypotheses retire. What killed them — knowledge-engineering cost —
   dissolves (LLMs replace hand-authored knowledge sources); what persists —
   control-policy tuning is hand-crafted and domain-specific — argues for
   mechanical dispatch rules (DAG ready set), not heuristic priorities.
   LLM-era revivals: blackboard coordination at ⅓–½ the tokens of
   message-passing at equal/better quality (arXiv:2507.01701); volunteer
   routing +13–57% (arXiv:2510.01285); shared-store beats centralized
   orchestration +10.5pts SWE-bench at ~50% cost (DeLM, arXiv:2606.10662).
   Multi-agent memory consistency is a named open problem (arXiv:2603.10062)
   — braind sidesteps it by construction: single daemon, version-keyed index
   rebuild, so every write is visible to every subsequent search.

## Full digests

The four full research digests (with per-finding sources) live in the
session transcript of 2026-07-03; the distilled findings above are the
load-bearing subset. Key primary sources: arXiv 2402.01817, 2311.05772,
2305.18323, 2308.10379, 2310.04406, 2305.16291, 2409.07429, 2307.07924,
2503.13657, 2307.03172, 2404.06654, 2403.05440, 2601.12359, 2507.01701,
2510.01285, 2606.10662, 2603.10062; anthropic.com/engineering
(multi-agent research system; effective context engineering);
research.trychroma.com/context-rot; Erman et al. 1980; Hayes-Roth 1985;
Corkill 2003.
