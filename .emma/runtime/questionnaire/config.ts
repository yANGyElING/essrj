import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import type { CardAccent } from "./view/card-theme.js";

export type CollapseKeySpec = string;
export type QuestionnaireConfig = {
	collapseKey?: CollapseKeySpec;
	locale?: string;
	cardAccent?: CardAccent;
};

export const DEFAULT_COLLAPSE_KEY: CollapseKeySpec = "ctrl+]";
export const COLLAPSE_KEY_OFF: CollapseKeySpec = "off";
export const DEFAULT_CARD_ACCENT: CardAccent = "slate";
export const CARD_ACCENT_OFF: CardAccent = "off";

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

export const LOCALES = ["de", "en", "es", "fr", "pt", "pt-BR", "ru", "uk", "zh"] as const;

function validateConfig(value: unknown): QuestionnaireConfig {
	if (!value || typeof value !== "object" || Array.isArray(value))
		throw new Error("Unsupported Emma questionnaire config: expected an object");
	const config = value as Record<string, unknown>;
	if (Object.keys(config).some(key => !["collapseKey", "locale", "cardAccent"].includes(key)))
		throw new Error("Unsupported Emma questionnaire config fields");
	if (config.collapseKey !== undefined && (typeof config.collapseKey !== "string" ||
		(config.collapseKey !== "off" && !isValidCollapseKeySpec(config.collapseKey.toLowerCase()))))
		throw new Error("Invalid Emma questionnaire collapseKey");
	if (config.locale !== undefined && !LOCALES.includes(config.locale as typeof LOCALES[number]))
		throw new Error("Unsupported Emma questionnaire locale");
	if (config.cardAccent !== undefined && !["off", "slate", "sand"].includes(config.cardAccent as string))
		throw new Error("Unsupported Emma questionnaire cardAccent");
	return config as QuestionnaireConfig;
}

function readObject(file: string): QuestionnaireConfig {
	let content: string;
	try { content = fs.readFileSync(file, "utf8"); }
	catch (error) { if ((error as NodeJS.ErrnoException).code === "ENOENT") return {}; throw error; }
	let value: unknown;
	try { value = JSON.parse(content); }
	catch { throw new Error("Invalid Emma questionnaire config JSON: " + file); }
	return validateConfig(value);
}

export function loadQuestionnaireConfig(
	env: NodeJS.ProcessEnv = process.env,
	home = os.homedir(),
): QuestionnaireConfig {
	return readObject(questionnaireConfigPath(env, home));
}

export function saveQuestionnaireConfig(
	patch: QuestionnaireConfig,
	env: NodeJS.ProcessEnv = process.env,
	home = os.homedir(),
): string {
	const file = questionnaireConfigPath(env, home);
	const current = readObject(file) ?? {};
	const next = validateConfig({ ...current, ...patch });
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

export function resolveCardAccent(config: Pick<QuestionnaireConfig, "cardAccent">): CardAccent {
	const raw = config.cardAccent?.trim().toLowerCase();
	if (!raw) return DEFAULT_CARD_ACCENT;
	if (raw === CARD_ACCENT_OFF || raw === "slate" || raw === "sand") return raw;
	return DEFAULT_CARD_ACCENT;
}
