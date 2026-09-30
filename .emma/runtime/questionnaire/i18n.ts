import * as fs from "node:fs";
import * as path from "node:path";
import { fileURLToPath } from "node:url";
import { loadQuestionnaireConfig } from "./config.js";
import { ROW_INTENT_META, type SentinelKind } from "./state/row-intent.js";

export const LOCALES = ["de", "en", "es", "fr", "pt", "pt-BR", "ru", "uk", "zh"] as const;
export type LocaleCode = (typeof LOCALES)[number];
export type LocaleOption = { code: LocaleCode; label: string };

const LOCALE_LABELS: Record<LocaleCode, string> = {
	de: "Deutsch",
	en: "English",
	es: "Español",
	fr: "Français",
	pt: "Português",
	"pt-BR": "Português (Brasil)",
	ru: "Русский",
	uk: "Українська",
	zh: "中文",
};
const localeDir = path.join(path.dirname(fileURLToPath(import.meta.url)), "locales");
const dictionaries = new Map<LocaleCode, Record<string, string>>();

for (const code of LOCALES) {
	const raw = JSON.parse(fs.readFileSync(path.join(localeDir, `${code}.json`), "utf8")) as Record<string, unknown>;
	dictionaries.set(
		code,
		Object.fromEntries(Object.entries(raw).filter((entry): entry is [string, string] => typeof entry[1] === "string")),
	);
}

let activeLocale: LocaleCode = "en";

export function normalizeLocale(value: unknown): LocaleCode | undefined {
	if (typeof value !== "string") return undefined;
	const raw = value.trim().replace(/\..*$/, "").replace(/_/g, "-");
	if (!raw) return undefined;
	const exact = LOCALES.find((code) => code.toLowerCase() === raw.toLowerCase());
	if (exact) return exact;
	const language = raw.split("-")[0]?.toLowerCase();
	return LOCALES.find((code) => code.toLowerCase() === language);
}

export function initializeLocale(explicit?: unknown, env: NodeJS.ProcessEnv = process.env): LocaleCode {
	const config = loadQuestionnaireConfig(env);
	activeLocale = normalizeLocale(explicit)
		?? normalizeLocale(config.locale)
		?? normalizeLocale(env.LC_ALL)
		?? normalizeLocale(env.LANG)
		?? "en";
	return activeLocale;
}

export function setLocale(value: unknown): LocaleCode | undefined {
	const locale = normalizeLocale(value);
	if (locale) activeLocale = locale;
	return locale;
}

export function getLocale(): LocaleCode {
	return activeLocale;
}

export function localeOptions(): LocaleOption[] {
	return LOCALES.map((code) => ({ code, label: LOCALE_LABELS[code] }));
}

export function t(key: string, fallback: string): string {
	return dictionaries.get(activeLocale)?.[key]
		?? dictionaries.get("en")?.[key]
		?? fallback;
}

export function displayLabel(kind: SentinelKind): string {
	return t(`sentinel.${kind}`, ROW_INTENT_META[kind].label);
}

export function localeDictionaries(): ReadonlyMap<LocaleCode, Record<string, string>> {
	return dictionaries;
}
