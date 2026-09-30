/**
 * Inbox watcher: tails events.jsonl for worker-addressed messages and
 * interrupt requests, then forwards accepted input into the worker's stdin.
 * A persisted cursor file keeps respawns from replaying events the previous
 * supervisor already delivered.
 *
 * Step 3 of the supervisor refactor: pulled out of supervisor.ts so the
 * orchestrator only needs to call `runInboxWatcher(...)`. Cursor
 * read/write helpers stay private to this module.
 */

import type { ChildProcessByStdio } from "node:child_process";
import fs from "node:fs";
import type { Readable, Writable } from "node:stream";

import {
  DEFAULT_INBOX_POLICY,
  matchesInboxPolicy,
  type InboxPolicy,
} from "../../core/index.js";

import type { WorkerAdapter } from "../../../adapters/index.js";
import { appendEvent } from "../../core/internal/store/events.js";
import { workerFile } from "../../core/internal/store/paths.js";
import { watchEvents } from "../../core/internal/store/watch.js";
import type { TurnTracker } from "./turns.js";

type Child = ChildProcessByStdio<Writable, Readable, Readable>;

const STEER_RETRY_INITIAL_MS = 100;
const STEER_RETRY_MAX_MS = 2_000;

export interface InboxWatcherArgs {
  channelName: string;
  workerName: string;
  adapter: WorkerAdapter;
  ctx: unknown;
  child: Child;
  signal: AbortSignal;
  /** Inbox delivery policy. Defaults to `explicitOnly` (legacy behavior). */
  inboxPolicy?: InboxPolicy;
  turnTracker?: TurnTracker;
}

export async function runInboxWatcher(args: InboxWatcherArgs): Promise<void> {
  const { channelName, workerName, adapter, ctx, child, signal } = args;
  const inboxPolicy = args.inboxPolicy ?? DEFAULT_INBOX_POLICY;
  // Resume from persisted cursor: first-time spawn → 0 (read full backlog);
  // respawn after kill → last forwarded seq (no replay).
  let cursor = readInboxCursor(channelName, workerName);

  for await (const ev of watchEvents(
    channelName,
    {
      self: workerName, // ignore our own events
      kind: ["message", "interrupt_requested"],
    },
    // First run with cursor=0 reads backlog from start; subsequent runs
    // use sinceSeq to skip already-processed events. Both cases tail
    // future events normally.
    { signal, sinceSeq: cursor, fromStart: cursor === 0 ? true : undefined },
  )) {
    if (signal.aborted) return;
    if (ev.kind === "message") {
      // Core decides delivery from the worker's inbox policy: explicitOnly
      // (default) consumes only targeted messages; broadcastAndExplicit
      // also consumes broadcasts.
      if (!matchesInboxPolicy(ev, workerName, inboxPolicy)) continue;
    } else if ((ev as { worker?: string }).worker !== workerName) {
      continue;
    }

    const text = ((ev as { text?: string }).text ?? "").trim();
    const interruptText = ((ev as { message?: string }).message ?? "").trim();
    const isInterrupt = ev.kind === "interrupt_requested";
    const isSteer = ev.kind === "message" &&
      (ev.meta as { emmaDelivery?: unknown } | undefined)?.emmaDelivery === "steer";
    if (!text && (!isInterrupt || !interruptText)) continue;

    // Block until the adapter says it can accept input (e.g. codex
    // thread/start has produced a threadId). Drop the message if we
    // never get ready before being aborted.
    if (!adapter.isReady(ctx)) {
      const deadline = Date.now() + 60_000;
      while (
        !adapter.isReady(ctx) &&
        (isSteer || Date.now() < deadline) &&
        !signal.aborted
      ) {
        await sleep(25);
      }
      if (!adapter.isReady(ctx)) {
        // A steer is durable and must be replayed after a failed handshake;
        // never consume it before Pi can accept the RPC request.
        if (isSteer) return;
        // Other legacy messages retain their bounded readiness behavior.
        cursor = ev.seq;
        writeInboxCursor(channelName, workerName, cursor);
        continue;
      }
    }

    if (!isInterrupt && !isSteer) {
      await waitForActiveTurnToFinish(args.turnTracker, signal);
      if (signal.aborted) return;
    }

    if (isInterrupt) {
      const aborted = args.turnTracker?.abortCurrent();
      if (aborted) {
        await appendEvent(channelName, {
          kind: "turn_finished",
          by: workerName,
          worker: workerName,
          inputSeq: aborted.inputSeq,
          turnId: aborted.turnId,
          outcome: "aborted",
        });
      }
      await appendEvent(channelName, {
        kind: "interrupted",
        by: workerName,
        worker: workerName,
        ...(aborted?.turnId ? { turnId: aborted.turnId } : {}),
        reason: "user",
        method: "stdin",
        outcome: aborted ? "interrupted" : "no-active-turn",
      });
      // EMMA ADAPTER: an idle interrupt must not start a model turn.
      if (args.turnTracker && !aborted) {
        cursor = ev.seq;
        writeInboxCursor(channelName, workerName, cursor);
        continue;
      }
    }
    let retryMs = STEER_RETRY_INITIAL_MS;
    while (!signal.aborted) {
      const steerActive = isSteer && Boolean(args.turnTracker?.current());
      let turn = steerActive ? undefined : args.turnTracker?.begin(ev.seq);
      try {
        if (turn) {
          await appendEvent(channelName, {
            kind: "turn_started",
            by: workerName,
            worker: workerName,
            inputSeq: ev.seq,
            turnId: turn.turnId,
          });
        }
        child.stdin.write(
          isInterrupt
            ? adapter.encodeInterruptMessage(interruptText, ctx)
            : isSteer
              ? adapter.encodeSteerMessage(text, ctx, {
                  inputSeq: ev.seq,
                  active: steerActive,
                })
              : adapter.encodeUserMessage(text, ctx, { inputSeq: ev.seq }),
        );
        // EMMA ADAPTER: Pi RPC's prompt response only acknowledges acceptance.
        // Do not advance the durable cursor until that response is observed;
        // agent_settled is projected later by the stdout pump as turn completion.
        if (!isInterrupt && adapter.waitForAccepted) {
          await adapter.waitForAccepted(ctx);
        }
        cursor = ev.seq;
        writeInboxCursor(channelName, workerName, cursor);
        break;
      } catch {
        if (turn) {
          args.turnTracker?.finish();
          await appendEvent(channelName, {
            kind: "turn_finished",
            by: workerName,
            worker: workerName,
            inputSeq: turn.inputSeq,
            turnId: turn.turnId,
            outcome: "aborted",
          }).catch(() => undefined);
          turn = undefined;
        }
        if (isSteer && !signal.aborted) {
          await sleep(retryMs);
          retryMs = Math.min(retryMs * 2, STEER_RETRY_MAX_MS);
          continue;
        }
        // stdin closed or a normal prompt was rejected; worker delivery cannot continue.
        return;
      }
    }
  }
}

/**
 * Per-worker inbox consumption cursor. Persisted to
 * `<worker>.inbox-cursor` so a respawn (same worker name) doesn't replay
 * messages that the previous supervisor already forwarded into the worker
 * process. The cursor is the highest seq we've already turned into a
 * worker stdin write.
 */
function readInboxCursor(channelName: string, workerName: string): number {
  try {
    const raw = fs.readFileSync(
      workerFile(channelName, workerName, "inbox-cursor"),
      "utf-8",
    );
    const n = Number(raw.trim());
    return Number.isFinite(n) && n > 0 ? n : 0;
  } catch {
    return 0;
  }
}

function writeInboxCursor(
  channelName: string,
  workerName: string,
  seq: number,
): void {
  try {
    fs.writeFileSync(
      workerFile(channelName, workerName, "inbox-cursor"),
      String(seq),
      "utf-8",
    );
  } catch {
    // ignore — cursor is best-effort; worst case we replay a message
  }
}

function sleep(ms: number): Promise<void> {
  return new Promise((r) => setTimeout(r, ms));
}

async function waitForActiveTurnToFinish(
  turnTracker: TurnTracker | undefined,
  signal: AbortSignal,
): Promise<void> {
  while (turnTracker?.current() && !signal.aborted) {
    await sleep(25);
  }
}
