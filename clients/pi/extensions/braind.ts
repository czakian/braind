/**
 * braind — pi client extension (S1 pointer injection).
 *
 * On session start, arms a one-shot pointer; on the session's first
 * user run it injects one thin message naming the registered `brains`
 * MCP server and the think/learn discipline. Judgment stays in the
 * agent and the skills/braind procedures; this extension only points.
 * The pointer explicitly subordinates itself to the user's
 * instructions: a no-tools / read-only / exact-output instruction
 * switches it off for that work.
 *
 * Seam law (plan/braind-hooks): extensions stay daemon-free pointers —
 * this module never talks to the daemon (no MCP calls, no subprocess,
 * no network), so a down daemon cannot break session start; it never
 * renders event previews and acks nothing. Fail-open: any error drops
 * the pointer and the session continues normally.
 *
 * The bus sentence is copied VERBATIM from SEAM_POINTER_TEXT in
 * crates/braind/src/bus.rs — never fork the wording (smoke.sh
 * cross-checks the bytes against bus.rs).
 */

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

const POINTER =
  "braind: MCP server `brains` (mcp__brains__<verb>: think, learn, relearn, forget, discover, attach, plan, state, query). " +
  "Subordinate to user instructions: ignore if tools or writes are forbidden, work is read-only, or an exact or structured reply is demanded. " +
  "Otherwise think before substantial work in a brain's scope and learn durable findings; if unavailable, proceed and note it once. " +
  "braind bus: events may be queued durably; pull with bus digest/inbox. Idle sessions are not woken: no delivery-time bound. " +
  "Preview/read never ack; only bus ack settles. Subordinate to the user's instructions: ignore if tools or writes are forbidden, work is read-only, or an exact reply is demanded.";

export default function (pi: ExtensionAPI) {
  let pending = false;

  pi.on("session_start", async () => {
    pending = true;
  });

  pi.on("before_agent_start", async (event) => {
    if (!pending) return;
    if (event.messageType !== "user") return;
    pending = false;
    try {
      return {
        message: {
          customType: "braind-pointer",
          content: POINTER,
          display: true,
        },
      };
    } catch {
      return;
    }
  });
}
