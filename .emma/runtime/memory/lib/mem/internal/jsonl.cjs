'use strict';

const fs = require('fs');
const CHUNK_SIZE = 256 * 1024;

function readJsonl(filePath, onLine) {
  let fd;
  try { fd = fs.openSync(filePath, 'r'); } catch { return; }
  const buffer = Buffer.alloc(CHUNK_SIZE);
  let rest = '';
  try {
    let stop = false;
    while (!stop) {
      const n = fs.readSync(fd, buffer, 0, CHUNK_SIZE, null);
      if (!n) break;
      const chunk = rest + buffer.toString('utf8', 0, n);
      let from = 0;
      while (true) {
        const nl = chunk.indexOf('\n', from);
        if (nl < 0) {
          rest = chunk.slice(from);
          break;
        }
        const line = chunk.slice(from, nl);
        from = nl + 1;
        if (!line || line.charCodeAt(0) !== 123) continue;
        try {
          if (onLine(JSON.parse(line)) === 'stop') {
            stop = true;
            break;
          }
        } catch {}
      }
    }
    if (!stop && rest && rest.charCodeAt(0) === 123) {
      try { onLine(JSON.parse(rest)); } catch {}
    }
  } finally {
    fs.closeSync(fd);
  }
}

function readJsonlFirst(filePath) {
  let first;
  readJsonl(filePath, (obj) => {
    first = obj;
    return 'stop';
  });
  return first;
}

function findInJsonl(filePath, predicate, maxLines = 200) {
  let count = 0;
  let found;
  readJsonl(filePath, (obj) => {
    count += 1;
    if (predicate(obj)) {
      found = obj;
      return 'stop';
    }
    if (count >= maxLines) return 'stop';
  });
  return found;
}

function readJsonFile(filePath) {
  try { return JSON.parse(fs.readFileSync(filePath, 'utf8')); } catch { return undefined; }
}

module.exports = { readJsonl, readJsonlFirst, findInJsonl, readJsonFile };
