import { existsSync } from "node:fs";
import { createRequire } from "node:module";
import { join } from "node:path";

const require = createRequire(import.meta.url);
const binaryName = process.platform === "win32" ? "rg.exe" : "rg";
const bundledRgPath = join(import.meta.dirname, "vendor", binaryName);
const bundledSqlJsPath = join(import.meta.dirname, "vendor", "sql-wasm.cjs");

export const rgPath = existsSync(bundledRgPath)
  ? bundledRgPath
  : resolveSourceRipgrep();

export function getSqlJsInitializer() {
  return require(existsSync(bundledSqlJsPath) ? bundledSqlJsPath : "sql.js");
}

function resolveSourceRipgrep() {
  const platformPackage = `@vscode/ripgrep-${process.platform}-${process.arch}`;
  try {
    return require.resolve(`${platformPackage}/bin/${binaryName}`);
  } catch {
    throw new Error(
      `Fast Context ripgrep asset is missing for ${process.platform}-${process.arch}`,
    );
  }
}
