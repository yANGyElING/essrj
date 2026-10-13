import path from "node:path";

function wslToWin(value: string): string | undefined {
	const match = value.replace(/\\/g, "/").match(/^\/mnt\/([a-zA-Z])(?:\/(.*))?$/);
	if (!match) return undefined;
	const drive = match[1].toUpperCase();
	const rest = match[2] ? `\\${match[2].replace(/\//g, "\\")}` : "\\";
	return `${drive}:${rest}`;
}

export function normalizeProjectPath(input: string | undefined, cwd: string): string {
	const raw = (input || cwd).trim() || cwd;
	// Keep WSL UNC spelling intact; the host and all local resolution are Windows.
	if (/^\\\\(?:wsl\$|wsl\.localhost)\\/i.test(raw.replace(/\//g, "\\")))
		return raw.replace(/\//g, "\\");
	const local = wslToWin(raw) ?? raw;
	return path.win32.isAbsolute(local) ? path.win32.normalize(local) : path.win32.resolve(cwd, local);
}
