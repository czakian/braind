# seeds/review — the procedures behind the reviewer skills

`/codex-review`, `/claude-review`, `/gemini-review` and `/muse-review`
([clients/review/](../../clients/review/)) carry only their invariant contract
in `SKILL.md`; the current best *procedure* for requesting and handling an
external review is a seed record here, imported into the `skills/review`
brain and improved there by relearning.

Import (daemon running; `./install.sh --seed` does this):

    braind corpus import seeds/review --brain skills/review --create \
      --description "how to request and handle independent reviews by other models (codex, claude, gemini, muse)"

Each file is a `kind: skill` record under the 600-token body cap, grounded by
the `agent-review` command it turns on, so it imports strict. The reviewer's
side — its role, `/think` rule and the `REVIEW-STATUS` reply protocol the
runner parses — is not here: it is fixed in
`clients/review/reviewer-prompt.md` plus the `Reviewer` persona.
Self-test: `think {query: "how do I get a codex review", brains: ["skills/review"]}`
must return `Procedure — request an external review`.
