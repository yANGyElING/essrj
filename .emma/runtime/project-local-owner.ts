import { existsSync, lstatSync, readFileSync, realpathSync } from "node:fs";
import { basename, dirname, isAbsolute, join, matchesGlob, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

export function shouldYieldToProject(extensionUrl: string, declaration: string, cwd = process.cwd()): boolean {
  const projectRoot = resolve(cwd);
  const emmaRoot = join(projectRoot, ".emma");
  const extensionPath = fileURLToPath(extensionUrl);
  if (isInside(emmaRoot, extensionPath)) return false;

  const manifestPath = join(emmaRoot, "package.json");
  const settingsPath = join(projectRoot, ".pi", "settings.json");
  if (!isRegularOwnedFile(projectRoot, manifestPath) || !isRegularOwnedFile(projectRoot, settingsPath)) return false;

  try {
    const manifest = JSON.parse(readFileSync(manifestPath, "utf8"));
    const settings = JSON.parse(readFileSync(settingsPath, "utf8"));
    if (manifest?.name !== "vibe-emma-local" || !Array.isArray(manifest.pi?.extensions) ||
        !manifest.pi.extensions.includes(declaration) || !Array.isArray(settings?.packages)) return false;
    const resource = resolve(emmaRoot, declaration.replace(/^\.\//, ""));
    if (!isRegularOwnedFile(emmaRoot, resource)) return false;
    const settingsRoot = dirname(settingsPath);
    return settings.packages.some((entry: string | { source?: string; extensions?: string[] }) => {
      const source = typeof entry === "string" ? entry : entry?.source;
      if (!source || !packageEntryEnables(entry, declaration, resource)) return false;
      return samePath(resolve(settingsRoot, source.replace(/\\/g, "/")), emmaRoot);
    });
  } catch {
    return false;
  }
}

function packageEntryEnables(entry: string | { autoload?: boolean; extensions?: string[] }, declaration: string, resource: string): boolean {
  if (typeof entry === "string") return true;
  if (entry.autoload === false) return false;
  if (entry.extensions === undefined) return true;
  if (!Array.isArray(entry.extensions)) return false;
  const relativePath = normalizeExactPath(declaration);
  const absolutePath = toPosix(resource);
  const fileName = basename(relativePath);
  const includes = entry.extensions.filter((value) => !/^[!+-]/.test(value));
  const excludes = entry.extensions.filter((value) => value.startsWith("!")).map((value) => value.slice(1));
  const forceIncludes = entry.extensions.filter((value) => value.startsWith("+")).map((value) => value.slice(1));
  const forceExcludes = entry.extensions.filter((value) => value.startsWith("-")).map((value) => value.slice(1));
  let enabled = includes.length === 0 || includes.some((pattern) => matchesPattern(pattern, relativePath, fileName, absolutePath));
  if (excludes.some((pattern) => matchesPattern(pattern, relativePath, fileName, absolutePath))) enabled = false;
  if (forceIncludes.some((pattern) => matchesExact(pattern, relativePath, absolutePath))) enabled = true;
  if (forceExcludes.some((pattern) => matchesExact(pattern, relativePath, absolutePath))) enabled = false;
  return enabled;
}

function matchesPattern(pattern: string, relativePath: string, fileName: string, absolutePath: string): boolean {
  const normalized = toPosix(pattern);
  return [relativePath, fileName, absolutePath].some((candidate) => matchesGlob(candidate, normalized));
}

function matchesExact(pattern: string, relativePath: string, absolutePath: string): boolean {
  const normalized = normalizeExactPath(pattern);
  return normalized === relativePath || normalized === absolutePath;
}

function normalizeExactPath(value: string): string {
  return toPosix(value).replace(/^\.\//, "");
}

function toPosix(value: string): string {
  return value.replace(/\\/g, "/");
}

function isRegularOwnedFile(root: string, file: string): boolean {
  if (!existsSync(file)) return false;
  try {
    if (!lstatSync(file).isFile()) return false;
    const realRoot = realpathSync(root);
    const realFile = realpathSync(file);
    return isInside(realRoot, realFile);
  } catch {
    return false;
  }
}

function isInside(root: string, candidate: string): boolean {
  const value = relative(resolve(root), resolve(candidate));
  return value === "" || (!value.startsWith(`..${sep}`) && value !== ".." && !isAbsolute(value));
}

function samePath(left: string, right: string): boolean {
  const normalize = (value: string) => {
    const resolved = resolve(value).replace(/[\\/]+$/, "");
    return process.platform === "win32" ? resolved.toLowerCase() : resolved;
  };
  return normalize(left) === normalize(right);
}
