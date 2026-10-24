import * as subagentFs from 'node:fs';
import { randomUUID as subagentUuid } from 'node:crypto';

const SUBAGENT_MAX_BYTES = 256 * 1024;
function subagentClip(value, bytes) {
  const text = String(value ?? '').replace(/[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]/g, '');
  if (Buffer.byteLength(text) <= bytes) return text;
  let end = 0, used = 0;
  for (const ch of text) { used += Buffer.byteLength(ch); if (used > bytes) break; end += ch.length; }
  return text.slice(0, end);
}

// Only the plugin's documented registry and the returned record's exported
// fields are observed. No task/session methods are replaced or controlled.
export function installSubagentBridge(pi, send, opts = {}) {
  // A quiet-but-alive run produces no dirty state, so nothing else would
  // advance the snapshot seq and the pane could not tell "quiet" from
  // "lost". Re-sending running metadata every heartbeat is an idempotent
  // upsert that keeps the pane's staleness clock honest.
  const HEARTBEAT_MS = opts.heartbeatMs ?? 10000;
  // The batch that carried a sealed run's final status may have been lost,
  // and nothing else will ever repeat it: re-send it a bounded number of
  // times before going quiet.
  const RESEND_MS = opts.resendMs ?? 15000;
  const RESENDS = 2;
  let root, epoch, seq = 0, timer, dirty = false, lastFlushAt = 0;
  const runs = new Map();
  const removers = [];
  const recordFor = id => {
    try { return globalThis[Symbol.for('pi-subagents:manager')]?.getRecord?.(id); }
    catch { return undefined; }
  };
  const statusOf = status => ({ running: 'running', queued: 'running', completed: 'completed', error: 'error', stopped: 'cancelled', aborted: 'cancelled', steered: 'steered' })[status];
  const unsubscribe = state => { try { state.unsubscribe?.(); } catch {} state.unsubscribe = undefined; };
  const touch = state => { dirty = true; if (state) state.dirty = true; };
  const updateMeta = (state, record) => {
    if (!record) return;
    const next = statusOf(record.status);
    if (next) state.run.status = next;
    if (Number.isFinite(record.startedAt)) state.run.started_at = Math.max(0, record.startedAt);
    if (Number.isFinite(record.completedAt)) state.run.completed_at = Math.max(state.run.started_at, record.completedAt);
    state.run.name = subagentClip(record.type ?? state.run.name, 512);
    state.run.title = subagentClip(record.description ?? state.run.title, 2048);
    if (state.run.status !== 'running') state.run.completed_at ??= Date.now();
  };
  const put = (state, key, kind, text, name, status) => {
    const clipped = subagentClip(text, 8192);
    if (Buffer.byteLength(String(text ?? '')) > 8192) state.run.truncated = true;
    let event = state.events.get(key);
    if (!event) {
      event = { id: key, kind, text: clipped };
      state.events.set(key, event);
      if (state.events.size > 128) {
        state.events.delete(state.events.keys().next().value);
        state.run.truncated = true;
      }
    } else { event.text = clipped; event.kind = kind; }
    if (name != null) event.name = subagentClip(name, 512);
    if (status != null) event.status = status;
    touch(state);
  };
  const messageKey = (state, message, preferred) => {
    let key = state.messageKeys.get(message);
    if (!key) { key = preferred ?? `m${++state.nextMessage}`; state.messageKeys.set(message, key); }
    return key;
  };
  const projectMessage = (state, message, preferred) => {
    if (!message || typeof message !== 'object') return;
    const key = messageKey(state, message, preferred);
    if (message.role === 'assistant') {
      for (const [index, block] of (Array.isArray(message.content) ? message.content : []).entries()) {
        const blockKey = `${state.generation}:${key}:${index}`;
        if (block.type === 'text') put(state, blockKey, 'text', block.text);
        else if (block.type === 'thinking' && !block.redacted && typeof block.thinking === 'string') put(state, blockKey, 'thinking', block.thinking);
        else if (block.type === 'toolCall' && typeof block.id === 'string') {
          let summary = '';
          // Only a small display summary; never serialize arbitrary details,
          // images, signatures, prompts or provider metadata.
          try { summary = JSON.stringify(block.arguments ?? {}); } catch {}
          const toolKey = `${state.generation}:tool:${subagentClip(block.id, 160)}`;
          put(state, toolKey, 'tool', summary, block.name, state.toolStatus.get(block.id) ?? 'running');
        }
      }
    } else if (message.role === 'toolResult') {
      const toolId = subagentClip(message.toolCallId, 160);
      const status = message.isError ? 'error' : 'completed';
      state.toolStatus.set(message.toolCallId, status);
      if (state.toolStatus.size > 128) state.toolStatus.delete(state.toolStatus.keys().next().value);
      const tool = state.events.get(`${state.generation}:tool:${toolId}`);
      if (tool) tool.status = status;
      const text = (Array.isArray(message.content) ? message.content : []).filter(b => b.type === 'text').map(b => b.text).join('\n');
      put(state, `${state.generation}:result:${toolId}`, 'result', text, message.toolName, status);
    }
  };
  const readMessages = state => {
    try {
      const messages = state.session?.messages;
      if (!Array.isArray(messages)) return;
      // SDK messages is a live finalized-message array. Object identity is
      // stable for finalized messages; streaming replacement is paired by the
      // message_start/update/end lifecycle, not timestamp/content equality.
      for (const message of messages) {
        const preferred = state.active && message === state.active.message ? state.active.key : undefined;
        projectMessage(state, message, preferred);
      }
    } catch { state.run.mode = 'unavailable'; }
  };
  const onSessionEvent = (state, event) => {
    if (state.root !== root || state.sealed) return;
    const message = event?.message;
    if (event.type === 'message_start') {
      if (message?.role === 'assistant') {
        const key = messageKey(state, message);
        state.active = { key, message };
        projectMessage(state, message, key);
      }
    } else if (event.type === 'message_update' || event.type === 'message_end') {
      if (message?.role === 'assistant') {
        const key = state.active?.key ?? messageKey(state, message);
        state.active = { key, message };
        projectMessage(state, message, key);
        if (event.type === 'message_end') state.active = undefined;
      } else { projectMessage(state, message); }
    } else if (event.type === 'tool_execution_start') {
      const id = event.toolCallId;
      if (typeof id === 'string') {
        state.toolStatus.set(id, 'running');
        if (state.toolStatus.size > 128) state.toolStatus.delete(state.toolStatus.keys().next().value);
        let summary = ''; try { summary = JSON.stringify(event.args ?? {}); } catch {}
        put(state, `${state.generation}:tool:${subagentClip(id, 160)}`, 'tool', summary, event.toolName, 'running');
      }
    } else if (event.type === 'tool_execution_end') {
      const id = event.toolCallId;
      if (typeof id === 'string') {
        const status = event.isError ? 'error' : 'completed';
        state.toolStatus.set(id, status);
        if (state.toolStatus.size > 128) state.toolStatus.delete(state.toolStatus.keys().next().value);
        const tool = state.events.get(`${state.generation}:tool:${subagentClip(id, 160)}`);
        if (tool) tool.status = status;
        const content = event.result?.content;
        if (Array.isArray(content)) put(state, `${state.generation}:result:${subagentClip(id, 160)}`, 'result', content.filter(b => b.type === 'text').map(b => b.text).join('\n'), event.toolName, status);
      }
    } else if (event.type === 'compaction_end') {
      // Keep the observed transcript; compaction changes model context, not
      // the identity of messages that have already been shown.
      state.active = undefined;
    }
    touch(state);
  };
  const attach = state => {
    try { attachAvailable(state); }
    catch {
      unsubscribe(state); state.session = undefined;
      let file;
      try { file = recordFor(state.run.id)?.outputFile; } catch {}
      readFile(state, file);
    }
  };
  const attachAvailable = state => {
    const record = recordFor(state.run.id);
    if (record?.rootSessionId && record.rootSessionId !== state.root) return;
    updateMeta(state, record);
    const session = record?.session;
    if (session && typeof session.subscribe === 'function' && Array.isArray(session.messages)) {
      if (session !== state.session) {
        unsubscribe(state);
        if ((state.sessionIdentity && state.sessionIdentity.deref() !== session) || state.run.mode === 'file') {
          state.generation++;
          state.events.clear();
          state.messageKeys = new WeakMap();
          state.toolStatus.clear();
          state.active = undefined;
        }
        state.session = session;
        state.sessionIdentity = new WeakRef(session);
        // Subscribe first; synchronous JS projection then establishes baseline.
        try { state.unsubscribe = session.subscribe(event => {
          try { onSessionEvent(state, event); }
          catch { state.run.mode = 'unavailable'; touch(state); }
        }); }
        catch { state.session = undefined; readFile(state, record?.outputFile); return; }
        readMessages(state);
        // A subscriber can attach after text_delta but before message_end.
        // Finalized messages do not include that in-flight assistant yet.
        const streaming = session.agent?.state?.streamingMessage;
        if (streaming?.role === 'assistant') {
          const key = messageKey(state, streaming);
          state.active = { key, message: streaming };
          projectMessage(state, streaming, key);
        }
      }
      state.run.mode = 'live';
      if (state.run.status !== 'running' && !state.finalRead) {
        readMessages(state); state.finalRead = true;
      }
    } else if (!state.session) readFile(state, record?.outputFile);
  };
  const readFile = (state, file) => {
    if (typeof file !== 'string' || !file) {
      state.run.mode = Date.now() - state.discovered < 5000 && state.run.status === 'running' ? 'waiting' : 'unavailable';
      return;
    }
    let fd;
    try {
      fd = subagentFs.openSync(file, 'r');
      const stat = subagentFs.fstatSync(fd);
      if (!stat.isFile()) return;
      const identity = `${stat.dev}:${stat.ino}:${file}`;
      if (state.fileIdentity !== identity || stat.size < state.offset) {
        state.fileIdentity = identity; state.offset = 0; state.partialBytes = Buffer.alloc(0); state.fileLine = 0; state.skipLine = false;
        state.generation++; state.events.clear(); state.messageKeys = new WeakMap(); state.toolStatus.clear();
      }
      // Bounded read; return on next tick for large files, never block Pi on an
      // unbounded transcript. Oversized lines are skipped and marked truncated.
      const count = Math.min(64 * 1024, Math.max(0, stat.size - state.offset));
      if (count) {
        const bytes = Buffer.alloc(count);
        const read = subagentFs.readSync(fd, bytes, 0, count, state.offset);
        state.offset += read;
        state.partial = Buffer.concat([state.partialBytes ?? Buffer.alloc(0), bytes.subarray(0, read)]);
        let newline;
        while ((newline = state.partial.indexOf(10)) >= 0) {
          const line = state.partial.subarray(0, newline); state.partial = state.partial.subarray(newline + 1);
          const index = state.fileLine++;
          if (state.skipLine) { state.skipLine = false; continue; }
          if (line.length > 64 * 1024) { state.run.truncated = true; continue; }
          try { projectMessage(state, JSON.parse(line.toString('utf8')).message, `f${index}`); }
          catch { state.run.truncated = true; }
        }
        if (state.partial.length > 64 * 1024) { state.partial = Buffer.alloc(0); state.skipLine = true; state.run.truncated = true; }
        state.partialBytes = state.partial;
      }
      state.fileCaughtUp = state.offset >= stat.size;
      state.run.mode = 'file';
    } catch { state.run.mode = 'unavailable'; }
    finally { if (fd !== undefined) try { subagentFs.closeSync(fd); } catch {} }
  };
  const flush = () => {
    if (!root || !dirty) return;
    dirty = false;
    const changed = [...runs.values()].filter(state => state.dirty);
    // Each bounded wire batch upserts identities. Never delete older task
    // records merely because their transcript fell out of the output cache.
    const snapshot = { v: 1, session_id: root, epoch, seq: ++seq, partial: runs.size > 0, runs: changed.slice(0, 32).map(state => ({ ...state.run, events: [...state.events.values()] })) };
    let bytes = Buffer.byteLength(JSON.stringify(snapshot));
    while (bytes > SUBAGENT_MAX_BYTES - 1024) {
      const largest = snapshot.runs.filter(r => r.events.length).sort((a, b) => JSON.stringify(b.events).length - JSON.stringify(a.events).length)[0];
      if (!largest) break;
      largest.events.shift(); largest.truncated = true;
      bytes = Buffer.byteLength(JSON.stringify(snapshot));
    }
    try {
      send(snapshot);
      lastFlushAt = Date.now();
      for (const state of changed.slice(0, 32)) state.dirty = false;
      if (changed.length > 32) dirty = true;
    } catch { dirty = true; }
  };
  const heartbeat = () => {
    if (!root || Date.now() - lastFlushAt < HEARTBEAT_MS) return;
    let alive = false;
    for (const state of runs.values()) {
      if (!state.sealed && state.run.status === 'running') { touch(state); alive = true; }
    }
    if (alive) flush();
  };
  const tick = () => {
    for (const state of runs.values()) {
      if (state.sealed) {
        if (state.resends > 0 && Date.now() >= (state.resendAt ?? 0)) {
          state.resendAt = Date.now() + RESEND_MS;
          state.resends--;
          touch(state);
        }
        continue;
      }
      const before = JSON.stringify(state.run);
      try { attach(state); }
      catch { state.run.mode = 'unavailable'; touch(state); }
      if (state.run.status !== 'running') {
        state.finishAt ??= Date.now();
        const age = Date.now() - state.finishAt;
        const complete = (state.run.mode === 'live' && state.session) || (state.run.mode === 'file' && state.fileCaughtUp);
        if ((complete && age >= 1000) || age >= 30000) {
          if (!complete) state.run.truncated = true;
          unsubscribe(state); state.sealed = true;
          state.resends = RESENDS; state.resendAt = Date.now() + RESEND_MS;
          // Release runtime references after the final projection; only bounded
          // display state and task metadata outlive the subscription.
          state.session = undefined; state.toolStatus.clear();
        }
      }
      if (before !== JSON.stringify(state.run)) touch(state);
    }
    heartbeat();
    trimCache();
    flush();
  };
  const trimCache = () => {
    const cached = [...runs.values()].filter(s => s.events.size > 0);
    while (cached.length > 32) {
      const old = cached.shift();
      old.events.clear(); old.run.truncated = true; touch(old);
    }
    let bytes = [...runs.values()].reduce((sum, state) => sum + JSON.stringify([...state.events.values()]).length * 3, 0);
    for (const state of runs.values()) {
      while (bytes > 4 * 1024 * 1024 && state.events.size) {
        const key = state.events.keys().next().value;
        bytes -= JSON.stringify(state.events.get(key)).length * 3;
        state.events.delete(key); state.run.truncated = true; touch(state);
      }
    }
  };
  const observe = (type, data) => {
    if (!root || !data || typeof data.id !== 'string' || !data.id || Buffer.byteLength(data.id) > 160) return;
    const record = recordFor(data.id);
    if (record?.parentAgentId || record?.workflowId || (record?.rootSessionId && record.rootSessionId !== root)) return;
    let state = runs.get(data.id);
    if (!state) {
      state = { root, run: { id: data.id, name: subagentClip(data.type, 512), title: subagentClip(data.description, 2048), status: 'running', started_at: Date.now(), mode: 'waiting', truncated: false },
        events: new Map(), messageKeys: new WeakMap(), toolStatus: new Map(), nextMessage: 0, generation: 0, discovered: Date.now(), offset: 0 };
      runs.set(data.id, state);
    } else if (type === 'started' && state.run.status !== 'running') {
      unsubscribe(state); state.session = undefined; state.sealed = false; state.finishAt = undefined; state.active = undefined; state.finalRead = false;
      // Finalized message identities are weakly held across sealed resumes;
      // reuse their keys instead of appending the same history again.
      state.run.status = 'running'; state.run.started_at = Date.now(); delete state.run.completed_at;
    }
    updateMeta(state, record);
    if (type === 'completed' || type === 'failed') {
      state.run.status = statusOf(data.status) ?? (type === 'failed' ? 'error' : 'completed');
      state.run.completed_at = record?.completedAt ?? Math.max(state.run.started_at, Date.now());
      state.finishAt = Date.now(); state.sealed = false; state.finalRead = false;
    }
    attach(state);
    touch(state); trimCache(); flush();
  };
  for (const type of ['started', 'completed', 'failed', 'steered', 'compacted']) {
    const off = pi.events?.on?.(`subagents:${type}`, data => { try { observe(type, data); } catch {} });
    if (typeof off === 'function') removers.push(off);
  }
  return {
    start(sessionId) {
      if (typeof sessionId !== 'string' || !sessionId || Buffer.byteLength(sessionId) > 200) return;
      if (root === sessionId) return;
      for (const state of runs.values()) unsubscribe(state);
      runs.clear(); clearInterval(timer);
      root = sessionId; epoch = subagentUuid(); seq = 0; dirty = true; lastFlushAt = Date.now();
      timer = setInterval(tick, 150); timer.unref?.(); flush();
    },
    stop() {
      clearInterval(timer); timer = undefined;
      for (const state of runs.values()) unsubscribe(state);
      runs.clear(); lastFlushAt = 0;
      if (root) { touch(); flush(); }
      root = undefined;
    },
    dispose() { this.stop(); for (const off of removers) off(); },
  };
}
