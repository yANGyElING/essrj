import fs from "node:fs";
import path from "node:path";

export const EMMA_CHANNEL_PROJECT = "_default";

function isWithin(root: string, candidate: string): boolean {
  const relative = path.relative(root, candidate);
  return relative === "" || (!relative.startsWith("..") && !path.isAbsolute(relative));
}

/** EMMA ADAPTER: bind the upstream project-scoped store to this project's durable .emma data. */
export function configureEmmaChannelStore(projectRoot: string): {
  root: string;
  projectKey: string;
} {
  const project = fs.realpathSync(path.resolve(projectRoot));
  const emmaPath = path.join(project, ".emma");
  if (!fs.existsSync(emmaPath)) fs.mkdirSync(emmaPath);
  const emmaRoot = fs.realpathSync(emmaPath);
  if (!isWithin(project, emmaRoot)) {
    throw new Error("Emma state directory resolves outside the project root");
  }

  const requestedRoot = path.join(emmaRoot, "channels");
  fs.mkdirSync(requestedRoot, { recursive: true });
  const channelRoot = fs.realpathSync(requestedRoot);
  if (!isWithin(emmaRoot, channelRoot)) {
    throw new Error("Emma channel directory resolves outside the Emma state root");
  }

  process.env.TRELLIS_CHANNEL_ROOT = channelRoot;
  process.env.TRELLIS_CHANNEL_PROJECT = EMMA_CHANNEL_PROJECT;
  return { root: channelRoot, projectKey: EMMA_CHANNEL_PROJECT };
}
