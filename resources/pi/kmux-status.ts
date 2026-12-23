/**
 * kmux status extension for pi.
 *
 * Reports the agent status with `kmux status <state>`. The command writes a
 * status file; it does nothing when pi does not run in a kmux pane.
 *
 * Ported from the workmux status extension (MIT, workmux contributors).
 */

import type { ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent";

type AssistantState = { stopReason?: string; errorMessage?: string };

export default function (pi: ExtensionAPI) {
  let sessionActive = false;
  let parentWorking = false;
  let parentAborted = false;
  let activeCount: number | undefined;
  let unsubscribe: (() => void) | undefined;
  let writes = Promise.resolve();
  let lastStatus: string | undefined;

  function setStatus(status: string) {
    // Event bus callbacks are not awaited by pi. Serialize external writes so an
    // older command cannot finish after a newer status and overwrite it.
    writes = writes.then(async () => {
      if (status === lastStatus) return;
      try {
        const code = (await pi.exec("kmux", ["status", status])).code;
        lastStatus = code === 0 ? status : undefined;
      } catch {
        lastStatus = undefined;
      }
    });
    return writes;
  }

  function isWorking() {
    return parentWorking || (activeCount ?? 0) > 0;
  }

  function reportActivity() {
    return setStatus(isWorking() ? "working" : parentAborted ? "paused" : "done");
  }

  function latestAssistantWasAborted(ctx: ExtensionContext) {
    const branch = ctx.sessionManager.getBranch() as Array<{
      type?: string;
      message?: AssistantState & { role?: string };
    }>;
    for (let index = branch.length - 1; index >= 0; index--) {
      const entry = branch[index];
      if (entry?.type !== "message" || entry.message?.role !== "assistant") {
        continue;
      }
      return (
        entry.message.stopReason === "aborted" ||
        (entry.message.stopReason === "error" &&
          /\boperation was aborted\b/i.test(entry.message.errorMessage ?? ""))
      );
    }
    return false;
  }

  pi.on("session_start", async (_event, ctx) => {
    unsubscribe?.();
    sessionActive = false;
    // RPC exposes UI callbacks but does not own an interactive pane.
    if (!ctx.hasUI || ctx.mode === "rpc") return;
    await writes;
    activeCount = undefined;
    lastStatus = undefined;
    parentWorking = !ctx.isIdle();
    parentAborted = latestAssistantWasAborted(ctx);
    sessionActive = true;
    unsubscribe = pi.events.on("suba:activity", (data) => {
      if (!sessionActive || !data || typeof data !== "object") return;
      const count = (data as { activeCount?: unknown }).activeCount;
      if (typeof count !== "number" || !Number.isSafeInteger(count) || count < 0) return;
      activeCount = count;
      return reportActivity();
    });
    // The publisher may have restored children before this handler subscribed.
    pi.events.emit("suba:activity:request", {});
    await writes;
  });

  pi.on("agent_start", async () => {
    if (!sessionActive) return;
    parentWorking = true;
    parentAborted = false;
    await setStatus("working");
  });

  pi.on("agent_settled", async (event, ctx) => {
    if (!sessionActive) return;
    parentAborted = event.aborted ?? latestAssistantWasAborted(ctx);
    parentWorking = !ctx.isIdle();
    await reportActivity();
  });

  pi.on("session_shutdown", async () => {
    unsubscribe?.();
    unsubscribe = undefined;
    const wasActive = sessionActive;
    sessionActive = false;
    if (wasActive && activeCount !== undefined) {
      await setStatus(parentAborted ? "paused" : "done");
    }
    await writes;
  });
}
