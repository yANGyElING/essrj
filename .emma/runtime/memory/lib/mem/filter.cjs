'use strict';

const path = require('path');

function parseDate(value) {
  if (!value) return null;
  const date = value instanceof Date ? value : new Date(value);
  return Number.isNaN(+date) ? null : date;
}

function inRange(iso, filter = {}) {
  const t = parseDate(iso);
  if (!t) return true;
  if (filter.since && t < filter.since) return false;
  if (filter.until && t > filter.until) return false;
  return true;
}

function inRangeOverlap(start, end, filter = {}) {
  const sRaw = start || end;
  const eRaw = end || start;
  if (!sRaw && !eRaw) return true;
  const s = parseDate(sRaw);
  const e = parseDate(eRaw);
  if (filter.since && e && e < filter.since) return false;
  if (filter.until && s && s > filter.until) return false;
  return true;
}

function normalizeProjectPath(value) {
  if (!value) return '';
  const raw = String(value).trim().replace(/\\/g, '/').replace(/\/+/g, '/');
  const drive = /^([A-Za-z]):\/?(.*)$/.exec(raw);
  if (drive) {
    const root = `/mnt/${drive[1].toLowerCase()}`;
    const rest = drive[2] ? `/${drive[2].replace(/^\/+/, '')}` : '';
    return trimTrailingSlash(path.posix.normalize(root + rest)).toLowerCase();
  }
  const resolved = path.resolve(raw)
    .replace(/\\/g, '/')
    .replace(/^\/mnt\/([A-Za-z])(?=\/|$)/, (_, letter) => `/mnt/${letter.toLowerCase()}`);
  const normalized = trimTrailingSlash(resolved);
  return /^\/mnt\/[a-z](?=\/|$)/.test(normalized) ? normalized.toLowerCase() : normalized;
}

function trimTrailingSlash(value) {
  return value.length > 1 ? value.replace(/\/+$/, '') : value;
}

function sameProject(sessionCwd, target) {
  if (!target) return true;
  if (!sessionCwd) return false;
  const session = normalizeProjectPath(sessionCwd);
  const root = normalizeProjectPath(target);
  return session === root || session.startsWith(root + '/');
}

module.exports = { inRange, inRangeOverlap, sameProject, normalizeProjectPath };
