import { lstatSync, readdirSync } from "node:fs";
import { basename, join } from "node:path";

const BRANCH = "├── ";
const LAST_BRANCH = "└── ";
const INDENT = "    ";
const VERTICAL = "│   ";

/**
 * Physically large dependency/build directories that Fast Context exploration
 * must never walk. Always excluded from rendered trees, on top of any
 * caller-provided excludes. Dot-directories are already skipped by the
 * renderer, so only plain names belong here.
 */
export const BIG_DIR_NAMES = [
  "node_modules",
  "dist",
  "build",
  "out",
  "coverage",
  "venv",
  "target",
  "__pycache__",
  "vendor",
  "deps",
  "third_party",
  "bundle",
  "bundled",
];

const BIG_DIR_EXCLUDES = BIG_DIR_NAMES.map(
  (name) => new RegExp(`(^|[\\\\/])${escapeRegExp(name)}([\\\\/]|$)`),
);

/**
 * Render the directory-tree subset used by Fast Context.
 *
 * @param {string} root
 * @param {{ maxDepth?: number, exclude?: RegExp[] }} [options]
 * @returns {string}
 */
export default function directoryTree(root, options = {}) {
  const maxDepth = Number.isFinite(options.maxDepth)
    ? Math.max(0, Math.trunc(options.maxDepth))
    : Number.POSITIVE_INFINITY;
  const exclude = [
    ...BIG_DIR_EXCLUDES,
    ...(Array.isArray(options.exclude) ? options.exclude : []),
  ];

  return render(basename(root), root, "", 0, "", true).join("\n");

  function render(name, absolute, relativePath, depth, prefix, isLast) {
    if (depth > 0 && name.startsWith(".")) return [];
    if (relativePath && exclude.some((pattern) => matches(pattern, relativePath))) return [];
    if (depth > maxDepth) return [];

    const stat = lstatSync(absolute);
    const isDirectory = stat.isDirectory();
    const line = depth === 0
      ? name
      : `${prefix}${isLast ? LAST_BRANCH : BRANCH}${name}`;
    const lines = [line];
    if (!isDirectory || depth >= maxDepth) return lines;

    const children = readdirSync(absolute).sort();
    const visible = children.filter((child) => {
      if (child.startsWith(".")) return false;
      const childRelative = relativePath ? join(relativePath, child) : child;
      return !exclude.some((pattern) => matches(pattern, childRelative));
    });

    for (let index = 0; index < visible.length; index++) {
      const child = visible[index];
      const childIsLast = index === visible.length - 1;
      const childPrefix = prefix + (depth > 0 ? (isLast ? INDENT : VERTICAL) : "");
      const childRelative = relativePath ? join(relativePath, child) : child;
      lines.push(...render(child, join(absolute, child), childRelative, depth + 1, childPrefix, childIsLast));
    }
    return lines;
  }
}

function matches(pattern, value) {
  pattern.lastIndex = 0;
  return pattern.test(value);
}

function escapeRegExp(value) {
  return value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}
