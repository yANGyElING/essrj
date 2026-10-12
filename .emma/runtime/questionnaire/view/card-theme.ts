/**
 * Card-scoped theme accents.
 *
 * The ask card renders inside the host terminal and inherits every color from the pi
 * `Theme` instance handed to `context.ui.custom((tui, theme, …))`. Users asked for the
 * card to carry its own restrained accent (iOS/Notion-like) while the rest of the app
 * keeps the configured theme — so instead of editing pi theme files, we wrap the theme
 * in a proxy that rewrites exactly two tokens:
 *
 *   - `accent`       (fg) — box border, pointer `❯`, option symbols, selected text
 *   - `selectedBg`   (bg) — the selected-row highlight and the header badge
 *
 * Everything else (`text`, `muted`, `dim`, `warning`, …) is passed through untouched,
 * so the global look is preserved. When the accent is `off`, no proxy is installed at
 * all and the card renders with the raw pi theme.
 *
 * Light/dark is detected from the resolved `text` color rather than a theme name: a
 * dark theme draws bright text, a light theme draws dark text. `getColorMode()`
 * decides whether the palette hex is emitted as truecolor or quantized into the
 * xterm-216 cube — the quantizer is replicated from pi's `theme.js` so a 256-color
 * terminal sees byte-identical output to what pi itself would have produced.
 */
import type { Theme, ThemeColor } from "@earendil-works/pi-coding-agent";
type ThemeBg = Parameters<Theme["bg"]>[0];

export type CardAccent = "off" | "slate" | "sand";

export interface CardPaletteVariant {
	/** Foreground accent hex. */
	readonly accent: string;
	/**
	 * Selected-row tint. Terminals have no alpha channel, so the translucent overlays the
	 * design demo used are baked down to a solid color: the accent blended ~13% over a
	 * typical background of the matching brightness. This reads as a subtle highlight
	 * rather than the heavy inverse-video block pi's default `selectedBg` gives.
	 */
	readonly selectedBg: string;
}

export interface CardPalette {
	readonly dark: CardPaletteVariant;
	readonly light: CardPaletteVariant;
}

/**
 * Palettes confirmed in the visual demo (`design.md`), each with a dark and a light variant.
 * `selectedBg` values are the accent blended over a representative background:
 * slate dark `#9aa8c7`→`#262931`, slate light `#4f6087`→`#dfe3ea`,
 * sand dark `#e0a066`→`#362a1f`, sand light `#a26629`→`#eee3d6`.
 */
export const CARD_PALETTES: Record<Exclude<CardAccent, "off">, CardPalette> = {
	slate: {
		dark: { accent: "#9aa8c7", selectedBg: "#262931" },
		light: { accent: "#4f6087", selectedBg: "#dfe3ea" },
	},
	sand: {
		dark: { accent: "#e0a066", selectedBg: "#362a1f" },
		light: { accent: "#a26629", selectedBg: "#eee3d6" },
	},
};

// ============================================================================
// ANSI emission — mirrors pi's theme.js so 256-color output is identical.
// ============================================================================

const CUBE_VALUES = [0, 95, 135, 175, 215, 255];
const GRAY_VALUES = Array.from({ length: 24 }, (_, i) => 8 + i * 10);

function hexToRgb(hex: string): { r: number; g: number; b: number } {
	const cleaned = hex.replace("#", "");
	if (cleaned.length !== 6) throw new Error(`Invalid hex color: ${hex}`);
	const r = parseInt(cleaned.substring(0, 2), 16);
	const g = parseInt(cleaned.substring(2, 4), 16);
	const b = parseInt(cleaned.substring(4, 6), 16);
	if (Number.isNaN(r) || Number.isNaN(g) || Number.isNaN(b)) throw new Error(`Invalid hex color: ${hex}`);
	return { r, g, b };
}

function colorDistance(r1: number, g1: number, b1: number, r2: number, g2: number, b2: number): number {
	const dr = r1 - r2;
	const dg = g1 - g2;
	const db = b1 - b2;
	return dr * dr * 0.299 + dg * dg * 0.587 + db * db * 0.114;
}

function findClosestCubeIndex(value: number): number {
	let minDist = Infinity;
	let minIdx = 0;
	for (let i = 0; i < CUBE_VALUES.length; i++) {
		const dist = Math.abs(value - CUBE_VALUES[i]);
		if (dist < minDist) {
			minDist = dist;
			minIdx = i;
		}
	}
	return minIdx;
}

function findClosestGrayIndex(gray: number): number {
	let minDist = Infinity;
	let minIdx = 0;
	for (let i = 0; i < GRAY_VALUES.length; i++) {
		const dist = Math.abs(gray - GRAY_VALUES[i]);
		if (dist < minDist) {
			minDist = dist;
			minIdx = i;
		}
	}
	return minIdx;
}

function rgbTo256(r: number, g: number, b: number): number {
	const rIdx = findClosestCubeIndex(r);
	const gIdx = findClosestCubeIndex(g);
	const bIdx = findClosestCubeIndex(b);
	const cubeIndex = 16 + 36 * rIdx + 6 * gIdx + bIdx;
	const cubeDist = colorDistance(r, g, b, CUBE_VALUES[rIdx]!, CUBE_VALUES[gIdx]!, CUBE_VALUES[bIdx]!);
	const gray = Math.round(0.299 * r + 0.587 * g + 0.114 * b);
	const grayIdx = findClosestGrayIndex(gray);
	const grayDist = colorDistance(r, g, b, GRAY_VALUES[grayIdx]!, GRAY_VALUES[grayIdx]!, GRAY_VALUES[grayIdx]!);
	const spread = Math.max(r, g, b) - Math.min(r, g, b);
	if (spread < 10 && grayDist < cubeDist) return 232 + grayIdx;
	return cubeIndex;
}

function hexTo256(hex: string): number {
	const { r, g, b } = hexToRgb(hex);
	return rgbTo256(r, g, b);
}

type ColorMode = "truecolor" | "256color";

function fgAnsi(color: string, mode: ColorMode): string {
	if (mode === "truecolor") {
		const { r, g, b } = hexToRgb(color);
		return `\x1b[38;2;${r};${g};${b}m`;
	}
	return `\x1b[38;5;${hexTo256(color)}m`;
}

function bgAnsi(color: string, mode: ColorMode): string {
	if (mode === "truecolor") {
		const { r, g, b } = hexToRgb(color);
		return `\x1b[48;2;${r};${g};${b}m`;
	}
	return `\x1b[48;5;${hexTo256(color)}m`;
}

// ============================================================================
// Brightness detection
// ============================================================================

/** Approximate an xterm-256 palette index as RGB for brightness math. */
function indexToRgb(index: number): { r: number; g: number; b: number } {
	if (index >= 16 && index <= 231) {
		const i = index - 16;
		return {
			r: CUBE_VALUES[Math.floor(i / 36)]!,
			g: CUBE_VALUES[Math.floor(i / 6) % 6]!,
			b: CUBE_VALUES[i % 6]!,
		};
	}
	if (index >= 232) {
		const v = 8 + (index - 232) * 10;
		return { r: v, g: v, b: v };
	}
	// Indices 0–15 are the standard ANSI colors; coarse but only used for the
	// brightness estimate, never for emission.
	const standard: Array<[number, number, number]> = [
		[0, 0, 0], [170, 0, 0], [0, 170, 0], [170, 85, 0], [0, 0, 170], [170, 0, 170],
		[0, 170, 170], [170, 170, 170], [85, 85, 85], [255, 85, 85], [85, 255, 85],
		[255, 255, 85], [85, 85, 255], [255, 85, 255], [85, 255, 255], [255, 255, 255],
	];
	const [r, g, b] = standard[index] ?? [170, 170, 170];
	return { r, g, b };
}

/**
 * Parse an ANSI foreground escape produced by `Theme.fg(color, "")` back into RGB.
 * Returns `undefined` for anything unrecognized, in which case the dark palette is used.
 */
export function parseFgAnsiRgb(ansi: string): { r: number; g: number; b: number } | undefined {
	const truecolor = /^\x1b\[38;2;(\d+);(\d+);(\d+)m/.exec(ansi);
	if (truecolor) {
		const [, r, g, b] = truecolor;
		return { r: Number(r), g: Number(g), b: Number(b) };
	}
	const indexed = /^\x1b\[38;5;(\d+)m/.exec(ansi);
	if (indexed) return indexToRgb(Number(indexed[1]));
	return undefined;
}

/**
 * A dark theme paints bright text (pi dark `#d4d4d4`), a light theme paints dark text
 * (pi light `#1f2328`). The grayscale midpoint cleanly separates the two.
 */
function isLightText(base: Theme): boolean {
	const probe = base.fg("text", "");
	const rgb = parseFgAnsiRgb(probe);
	if (!rgb) return false;
	const gray = 0.299 * rgb.r + 0.587 * rgb.g + 0.114 * rgb.b;
	return gray < 120;
}

// ============================================================================
// The proxy
// ============================================================================

/** Tokens this layer rewrites; everything else is delegated to the base theme. */
const REMAPPED_FG = new Set<ThemeColor>(["accent"]);
const REMAPPED_BG = new Set<ThemeBg>(["selectedBg"]);

/**
 * Wrap `base` so the two card tokens resolve against `palette`, chosen automatically
 * for the terminal's brightness. Non-remapped tokens, `bold`, `getColorMode()`, and
 * every other method pass straight through, so pi internals keep working unchanged.
 */
export function wrapCardTheme(base: Theme, palette: CardPalette): Theme {
	const variant = isLightText(base) ? palette.light : palette.dark;
	const mode: ColorMode = base.getColorMode?.() ?? "truecolor";
	const accent = fgAnsi(variant.accent, mode);
	const selectedBg = bgAnsi(variant.selectedBg, mode);

	const withFg = (text: string): string => `${accent}${text}\x1b[39m`;
	const withBg = (text: string): string => `${selectedBg}${text}\x1b[49m`;

	return new Proxy(base, {
		get(target, prop, receiver) {
			switch (prop) {
				case "fg":
					return (color: ThemeColor, text: string) =>
						REMAPPED_FG.has(color) ? withFg(text) : target.fg(color, text);
				case "bg":
					return (color: ThemeBg, text: string) =>
						REMAPPED_BG.has(color) ? withBg(text) : target.bg(color, text);
				case "getFgAnsi":
					return (color: ThemeColor) => (REMAPPED_FG.has(color) ? accent : target.getFgAnsi(color));
				case "getBgAnsi":
					return (color: ThemeBg) => (REMAPPED_BG.has(color) ? selectedBg : target.getBgAnsi(color));
				default:
					return Reflect.get(target, prop, receiver);
			}
		},
	}) as Theme;
}
