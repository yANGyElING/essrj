import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";

export type CollapseKeySpec = string;
export type QuestionnaireConfig = {
	collapseKey?: CollapseKeySpec;
	locale?: string;
};

export const DEFAULT_COLLAPSE_KEY: CollapseKeySpec = "ctrl+]";
export const COLLAPSE_KEY_OFF: CollapseKeySpec = "off";

const SPECIAL_KEYS = new Set([
	"escape", "esc", "enter", "return", "tab", "space", "backspace", "delete",
	"insert", "clear", "home", "end", "pageup", "pagedown", "up", "down",
	"left", "right", ...Array.from({ length: 12 }, (_, index) => `f${index + 1}`),
]);
const MODIFIERS = new Set(["ctrl", "shift", "alt", "super"]);

function expandHome(value: string, home: string): string {
	if (value === "~") return home;
	if (value.startsWith("~/") || value.startsWith("~\\")) return path.join(home, value.slice(2));
	return value;
}

function configHome(env: NodeJS.ProcessEnv, home: string): string {
	const configured = expandHome(String(env.XDG_CONFIG_HOME ?? "").trim(), home);
	return configured && path.isAbsolute(configured) ? configured : path.join(home, ".config");
}

export function questionnaireConfigPath(
	env: NodeJS.ProcessEnv = process.env,
	home = os.homedir(),
): string {
	return path.join(configHome(env, home), "vibe-emma", "questionnaire.json");
}

function readObject(file: string): Record<string, unknown> | null {
	if (!fs.existsSync(file)) return null;
	try {
		const value = JSON.parse(fs.readFileSync(file, "utf8"));
		return value && typeof value === "object" && !Array.isArray(value) ? value : {};
	} catch (error) {
		const message = error instanceof Error ? error.message : String(error);
		console.error(`vibe-emma: invalid questionnaire config at ${file}, using defaults — ${message}`);
		return {};
	}
}

function normalizeConfig(value: Record<string, unknown>): QuestionnaireConfig {
	return {
		...(typeof value.collapseKey === "string" ? { collapseKey: value.collapseKey } : {}),
		...(typeof value.locale === "string" ? { locale: value.locale } : {}),
	};
}

export function loadQuestionnaireConfig(
	env: NodeJS.ProcessEnv = process.env,
	home = os.homedir(),
): QuestionnaireConfig {
	const canonical = questionnaireConfigPath(env, home);
	const canonicalValue = readObject(canonical);
	if (canonicalValue !== null) return normalizeConfig(canonicalValue);

	const defaultCanonical = path.join(home, ".config", "vibe-emma", "questionnaire.json");
	if (defaultCanonical !== canonical) {
		const defaultValue = readObject(defaultCanonical);
		if (defaultValue !== null) return normalizeConfig(defaultValue);
	}

	const legacyQuestionnaire = readObject(path.join(home, ".config", "rpiv-ask-user-question", "config.json"));
	const legacyLocale = readObject(path.join(home, ".config", "rpiv-i18n", "locale.json"));
	return {
		...(typeof legacyQuestionnaire?.collapseKey === "string"
			? { collapseKey: legacyQuestionnaire.collapseKey }
			: {}),
		...(typeof legacyLocale?.locale === "string" ? { locale: legacyLocale.locale } : {}),
	};
}

export function saveQuestionnaireConfig(
	patch: QuestionnaireConfig,
	env: NodeJS.ProcessEnv = process.env,
	home = os.homedir(),
): string {
	const file = questionnaireConfigPath(env, home);
	const current = readObject(file) ?? {};
	const next = normalizeConfig({ ...current, ...patch });
	fs.mkdirSync(path.dirname(file), { recursive: true });
	const staged = `${file}.${process.pid}.${Date.now()}.tmp`;
	fs.writeFileSync(staged, `${JSON.stringify(next, null, 2)}\n`, "utf8");
	fs.renameSync(staged, file);
	return file;
}

function isValidCollapseKeySpec(spec: string): boolean {
	if (!spec || spec.startsWith("+") || spec.endsWith("+") || spec.includes("++")) return false;
	const parts = spec.split("+");
	const base = parts.at(-1) ?? "";
	const modifiers = parts.slice(0, -1);
	if (modifiers.length !== new Set(modifiers).size) return false;
	if (!modifiers.every((modifier) => MODIFIERS.has(modifier))) return false;
	return base.length === 1
		? /[a-z0-9_\-!@#$%^&*()|~`'":;,./<>?[\]{}=\\]/.test(base)
		: SPECIAL_KEYS.has(base);
}

export function resolveCollapseKey(config: Pick<QuestionnaireConfig, "collapseKey">): CollapseKeySpec {
	const raw = config.collapseKey?.trim().toLowerCase();
	if (!raw) return DEFAULT_COLLAPSE_KEY;
	if (raw === COLLAPSE_KEY_OFF) return COLLAPSE_KEY_OFF;
	return isValidCollapseKeySpec(raw) ? raw : DEFAULT_COLLAPSE_KEY;
}
