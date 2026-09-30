'use strict';

const crypto = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');

const START = '<!-- vibe-emma:caveman:start -->';
const END = '<!-- vibe-emma:caveman:end -->';
const CAVEMAN_REMINDER = 'CAVEMAN: Lead with the direct answer; keep only details needed to act, judge correctness, or understand material risk; stop when sufficient.';

function readJson(filePath) {
  try { return JSON.parse(fs.readFileSync(filePath, 'utf8')); } catch { return null; }
}
function fingerprint(value) {
  return crypto.createHash('sha256').update(value, 'utf8').digest('hex');
}
function expectedBlock(rulesPath) {
  const rules = fs.readFileSync(rulesPath, 'utf8').trim();
  return {
    text: `${START}\n# Caveman Output Style\n\n${rules}\n${END}`,
    fingerprint: fingerprint(rules),
  };
}
function cavemanEnabled(cwd, rulesPath) {
  const state = readJson(path.join(cwd, '.emma', 'plugins', 'caveman', 'data', 'state.json'));
  if (!state || state.enabled !== true || state.runtime !== 'pi') return false;
  let expected;
  let content;
  try {
    expected = expectedBlock(rulesPath);
    content = fs.readFileSync(path.join(cwd, 'AGENTS.md'), 'utf8');
  } catch { return false; }
  if (state.rulesFingerprint !== expected.fingerprint) return false;
  const start = content.indexOf(START);
  if (start < 0 || content.indexOf(START, start + START.length) >= 0) return false;
  const end = content.indexOf(END, start + START.length);
  if (end < 0 || content.indexOf(END, end + END.length) >= 0) return false;
  return content.slice(start, end + END.length) === expected.text;
}
function buildBeforeAgentStartResult(systemPrompt, cwd, rulesPath) {
  if (!cavemanEnabled(cwd, rulesPath)) return undefined;
  const current = typeof systemPrompt === 'string' ? systemPrompt : '';
  if (current.includes(CAVEMAN_REMINDER)) return { systemPrompt: current };
  return { systemPrompt: current ? `${current}\n${CAVEMAN_REMINDER}` : CAVEMAN_REMINDER };
}

module.exports = { CAVEMAN_REMINDER, buildBeforeAgentStartResult, cavemanEnabled };
