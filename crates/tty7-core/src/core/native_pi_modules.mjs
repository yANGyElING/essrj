import { readFileSync } from "node:fs";
import { resolve, dirname } from "node:path";
import { pathToFileURL } from "node:url";

// Pi virtualizes its public extension imports, but not every SDK subpath.
// Resolve missing subpaths against the running Pi, not tty7's extension folder.
export async function loadNativePiEstimate(importModule = specifier => import(specifier), entry = process.argv[1]) {
    const specifier = "@earendil-works/pi-ai/utils/estimate";
    try {
        return await importModule(specifier);
    } catch (error) {
        if (!entry) throw error;
        const { findPackageJSON } = await importModule("node:module");
        const manifest = findPackageJSON(specifier, pathToFileURL(resolve(entry)));
        if (!manifest) throw error;
        const { exports: exportsMap } = JSON.parse(readFileSync(manifest, "utf8"));
        const target = exportsMap?.["./utils/*"]?.import;
        if (typeof target !== "string" || !target.startsWith("./")) throw error;
        return importModule(pathToFileURL(resolve(dirname(manifest), target.replaceAll("*", "estimate"))).href);
    }
}
