'use strict';

const INJECTION_TAGS = [
  'system-reminder',
  'task-status',
  'ready',
  'current-state',
  'workflow',
  'workflow-state',
  'guidelines',
  'instructions',
  'command-name',
  'command-message',
  'command-args',
  'local-command-stdout',
  'local-command-stderr',
  'permissions instructions',
  'collaboration_mode',
  'environment_context',
  'skills_instructions',
  'auto_compact_summary',
  'user_instructions',
];

function escapeRe(value) {
  return String(value).replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

function stripInjectionTags(text) {
  let out = String(text || '');
  for (const tag of INJECTION_TAGS) {
    out = out.replace(new RegExp(`<${escapeRe(tag)}[^>]*>[\\s\\S]*?</${escapeRe(tag)}>`, 'gi'), '');
  }
  out = out.replace(/^# AGENTS\.md instructions(?: for[^\n]*)?[\s\S]*?(?=\n\n[A-Z一-龥]|$)/, '');
  return out.replace(/\r/g, '').replace(/\n{3,}/g, '\n\n').trim();
}

function cleanText(text) {
  return stripInjectionTags(text).trim();
}

function isBootstrapTurn(cleaned, originalLength) {
  const value = String(cleaned || '').trim();
  if (value.startsWith('# AGENTS.md instructions')) return true;
  if (Number(originalLength) > 4000 && /^<INSTRUCTIONS>/i.test(value)) return true;
  if (Number(originalLength) > 4000 && /^You are Codex, a coding agent/i.test(value)) return true;
  return false;
}

function textFromContent(content, allowedPartTypes) {
  if (typeof content === 'string') return content;
  if (!Array.isArray(content)) return '';
  const out = [];
  for (const part of content) {
    if (!part) continue;
    if (typeof part === 'string') {
      out.push(part);
      continue;
    }
    if (allowedPartTypes && part.type && !allowedPartTypes.has(part.type)) continue;
    const text = part.text || part.content || part.input_text || part.output_text || '';
    if (typeof text === 'string' && text) out.push(text);
  }
  return out.join('\n\n');
}

function isNoiseText(text, originalLength) {
  const value = String(text || '');
  if (value.length > 20000) return true;
  if (value.includes('CAVEMAN MODE ACTIVE')) return true;
  if (Number(originalLength) > 4000 && value.includes('You are Codex, a coding agent')) return true;
  return false;
}

function buildCleanTurn(role, rawText, prefix) {
  const originalLength = String(rawText || '').length;
  const text = cleanText(rawText);
  if (!text) return null;
  if (isBootstrapTurn(text, originalLength)) return null;
  if (isNoiseText(text, originalLength)) return null;
  return { role, text: prefix ? `${prefix}\n${text}` : text };
}

module.exports = {
  INJECTION_TAGS,
  stripInjectionTags,
  cleanText,
  isBootstrapTurn,
  isNoiseText,
  textFromContent,
  buildCleanTurn,
};
