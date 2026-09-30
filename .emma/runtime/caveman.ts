import { existsSync } from "node:fs";
import { createRequire } from "node:module";
import * as path from "node:path";
import { fileURLToPath } from "node:url";
import { shouldYieldToProject } from "./project-local-owner.ts";

const require = createRequire(import.meta.url);
const { buildBeforeAgentStartResult } = require("./caveman-helper.cjs") as {
	buildBeforeAgentStartResult: (
		systemPrompt: string,
		cwd: string,
		rulesPath: string,
	) => { systemPrompt: string } | undefined;
};

const packageRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const localRulesPath = path.join(path.dirname(fileURLToPath(import.meta.url)), "caveman", "rules", "caveman-ultra.md");
const rulesPath = existsSync(localRulesPath)
	? localRulesPath
	: path.join(packageRoot, "plugins", "caveman", "rules", "caveman-ultra.md");

type PiExtensionApi = {
	on: (
		event: "before_agent_start",
		handler: (
			event: { systemPrompt?: string },
			context: { cwd?: string },
		) => { systemPrompt: string } | undefined,
	) => void;
};

export default function cavemanExtension(pi: PiExtensionApi): void {
	if (shouldYieldToProject(import.meta.url, "./runtime/caveman.ts")) return;
	pi.on("before_agent_start", (event, context) =>
		buildBeforeAgentStartResult(
			event.systemPrompt ?? "",
			typeof context.cwd === "string" ? context.cwd : process.cwd(),
			rulesPath,
		),
	);
}
