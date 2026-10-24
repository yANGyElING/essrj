import { spawn as subagentSpawn } from 'node:child_process';

// Coalesce pending updates by identity. Metadata grows with the session's run
// list; output for each identity is bounded by the adapter's wire budget.
export function createSubagentSender(exe, slug, spawn = subagentSpawn) {
  let active, retry, stopped = false, failures = 0, epoch, header, seq = 0;
  let current;
  const pending = new Map();
  const pump = () => {
    if (active || (!current && !header)) return;
    if (!current) {
      const entries = [...pending.entries()].slice(0, 32);
      const snapshot = { ...header, seq: ++seq, runs: [], partial: header.partial };
      for (const [, run] of entries) {
        snapshot.runs.push(run);
        if (Buffer.byteLength(JSON.stringify(snapshot)) > 256 * 1024) {
          snapshot.runs.pop(); break;
        }
      }
      current = { value: JSON.stringify(snapshot), epoch, repeats: 0 };
      for (const run of snapshot.runs) pending.delete(run.id);
      header = pending.size ? header : undefined;
    }
    const sending = current;
    let child, timeout, finished = false;
    const done = success => {
      if (finished) return;
      finished = true; clearTimeout(timeout); active = undefined;
      if (current !== sending) { failures = 0; }
      else if (!success) { failures++; }
      else if (++sending.repeats >= 2) { current = undefined; failures = 0; }
      // Replay every completed batch once as well as retrying CLI failures.
      // Same-sequence duplicate parts are idempotent and repair a dropped part.
      if (!stopped) {
        retry = setTimeout(pump, success ? 50 : Math.min(5000, 100 * 2 ** Math.min(failures, 6)));
        retry.unref?.();
      }
    };
    try {
      child = spawn(exe, ['agent-hook', slug, 'subagents'], { stdio: ['pipe', 'ignore', 'ignore'], windowsHide: true });
      active = child;
      child.once('error', () => done(false));
      child.once('close', code => done(code === 0));
      child.stdin.on('error', () => done(false));
      timeout = setTimeout(() => { child.kill(); done(false); }, 5000);
      timeout.unref?.();
      child.stdin.end(sending.value);
    } catch { done(false); }
  };
  return {
    send(snapshot) {
      if (stopped) return;
      if (Buffer.byteLength(JSON.stringify(snapshot)) > 256 * 1024) throw Error('subagent snapshot exceeds wire budget');
      if (snapshot.epoch !== epoch) {
        epoch = snapshot.epoch; seq = 0; pending.clear(); current = undefined;
      }
      header = { ...snapshot, runs: undefined };
      for (const run of snapshot.runs) pending.set(run.id, { ...run, events: [...run.events] });
      // An unavailable hook must not retain an unbounded transcript for every
      // task. Keep all identities, but bound the pending output independently.
      let bytes = [...pending.values()].reduce((n, run) => n + Buffer.byteLength(JSON.stringify(run.events)), 0);
      for (const run of pending.values()) {
        while (bytes > 4 * 1024 * 1024 && run.events.length) {
          bytes -= Buffer.byteLength(JSON.stringify(run.events.shift()));
          run.truncated = true;
        }
      }
      pump();
    },
    dispose() {
      if (stopped) return;
      stopped = true;
      clearTimeout(retry);
      // Drain instead of kill: the tail batches often carry the session's
      // final state — completed runs, or the clearing snapshot at shutdown.
      // Let an in-flight child finish, and flush whatever is still queued
      // exactly once; done() never reschedules once stopped.
      if (!active) pump();
    },
  };
}
