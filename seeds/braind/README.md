# seeds/braind — the procedures behind the eleven skills

DESIGN-v1 §8.1: each user-facing skill (`/create-brain`, `/create-skill`,
`/attach`, `/detach`, `/learn`, `/relearn`, `/forget`, `/discover`,
`/scheme`, `/decide`, `/prove-rs`) carries only its invariant contract in the plugin's
`SKILL.md`; the current best *procedure* is a seed record here, imported into
the `skills/braind` brain and improved there by relearning — shared with every
agent on the host instead of frozen in a plugin checkout.

Import (daemon running):

    braind corpus import seeds/braind --brain skills/braind --create \
      --description "how to use braind: the procedures behind the eleven skills"

Each file is a `kind: skill` record under the 600-token body cap, grounded
by a `command` (the wire call the procedure turns on) so it imports strict.
Self-test: `think {query: "how do I create a brain", brains: ["skills/braind"]}`
must return the create-brain procedure.
