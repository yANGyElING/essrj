'use strict';

const { queryTokens, occurrenceCount } = require('./search.cjs');
let sessions;

function tokenHits(text, tokens) {
  const lower = String(text || '').toLowerCase();
  if (!tokens.every((token) => lower.includes(token))) return 0;
  return tokens.reduce((sum, token) => sum + occurrenceCount(lower, token), 0);
}

function selectContextTurns(turns, grep, nTurns, around, maxChars) {
  const tokens = queryTokens(grep);
  let hitIndices = [];
  let totalHitTurns = 0;

  if (tokens.length) {
    const ranked = [];
    for (let i = 0; i < turns.length; i++) {
      const turn = turns[i];
      const hits = tokenHits(turn && turn.text, tokens);
      if (hits > 0) ranked.push({ idx: i, role: turn.role, hits });
    }
    totalHitTurns = ranked.length;
    ranked.sort((a, b) => {
      if (a.role !== b.role) return a.role === 'user' ? -1 : 1;
      return b.hits - a.hits || a.idx - b.idx;
    });
    hitIndices = ranked.slice(0, nTurns).map((item) => item.idx);
  } else {
    hitIndices = Array.from({ length: Math.min(nTurns, turns.length) }, (_, i) => i);
  }

  const display = new Set();
  for (const idx of hitIndices) {
    for (let i = Math.max(0, idx - around); i <= Math.min(turns.length - 1, idx + around); i++) display.add(i);
  }

  const hitSet = new Set(hitIndices);
  const selected = [];
  let used = 0;
  const perTurnCap = Math.max(1, Math.floor(maxChars / 2));
  for (const idx of [...display].sort((a, b) => a - b)) {
    const turn = turns[idx];
    if (!turn) continue;
    let text = String(turn.text || '');
    if (text.length > perTurnCap) text = `${text.slice(0, perTurnCap)}\n…[+${turn.text.length - perTurnCap} chars]`;
    if (selected.length && used + text.length > maxChars) break;
    selected.push({ idx, role: turn.role, text, isHit: hitSet.has(idx) });
    used += text.length;
  }
  return { turns: selected, totalHitTurns, budgetUsed: used };
}

function readMemContext(options = {}) {
  sessions = sessions || require('./sessions.cjs');
  const filter = sessions.resolveFilter(options.filter);
  const session = sessions.findSessionById(options.sessionId, filter);
  if (!session) throw new sessions.MemSessionNotFoundError(options.sessionId);
  const turns = sessions.extractDialogue(session);
  const selected = selectContextTurns(
    turns,
    typeof options.grep === 'string' ? options.grep : undefined,
    options.turns || 3,
    options.around == null ? 1 : options.around,
    options.maxChars || 6000,
  );
  return {
    session,
    query: options.grep,
    totalTurns: turns.length,
    totalHitTurns: selected.totalHitTurns,
    mergedChildren: 0,
    budgetUsed: selected.budgetUsed,
    maxChars: options.maxChars || 6000,
    turns: selected.turns,
    warnings: [],
  };
}

module.exports = { selectContextTurns, readMemContext };
