import { existsSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";
import registerSubagent from "./subagent.js";
import { registerEmmaChannelTool } from "./channel-tool.js";

function legacyLocalOwner(root: string): boolean {
  const settings = join(root, ".pi", "settings.json");
  const manifest = join(root, ".emma", "package.json");
  if (!existsSync(settings) || !existsSync(manifest)) return false;
  try {
    const config = JSON.parse(readFileSync(settings, "utf8"));
    const local = JSON.parse(readFileSync(manifest, "utf8"));
    return local.pi?.extensions?.includes("./runtime/subagent.ts") === true &&
      (config.packages ?? []).some((entry: string | { source?: string; extensions?: string[] }) => {
        const source = typeof entry === "string" ? entry : entry.source;
        if (!source || (typeof entry !== "string" && entry.extensions?.length === 0)) return false;
        return resolve(root, ".pi", source.replace(/\\/g, "/")) === resolve(root, ".emma");
      });
  } catch {
    return false;
  }
}

export default function publicToolsExtension(pi: ExtensionAPI): void {
  if (process.env.EMMA_SUBAGENT_CHILD === "1" || process.env.EMMA_CHANNEL_WORKER === "1") return;
  registerSubagent(pi as unknown as Parameters<typeof registerSubagent>[0]);
  registerEmmaChannelTool(pi);

  pi.on("session_start", () => {
    pi.setActiveTools(pi.getActiveTools().filter((name) => name !== "subagent" && name !== "channel"));
  });
  pi.on("tool_call", (event, context) => {
    if ((event.toolName === "subagent" || event.toolName === "channel") && legacyLocalOwner(context.cwd))
      return { block: true, reason: "Update this project's legacy Emma workflow; it still registers a local public subagent alongside the Pi plugin." };
    return undefined;
  });
}
