import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, mkdirSync, writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { loadNativePiEstimate } from "./native_pi_modules.mjs";

test("native estimate uses Pi's virtual module when available", async () => {
    const expected = { estimateContextTokens: () => ({ tokens: 1 }) };
    assert.equal(await loadNativePiEstimate(async () => expected), expected);
});

test("missing virtual subpath resolves the ESM-only export beside the running Pi", async () => {
    const dir = mkdtempSync(join(tmpdir(), "tty7-native-modules-"));
    try {
        const pkg = join(dir, "node_modules", "@earendil-works", "pi-ai");
        mkdirSync(join(pkg, "dist", "utils"), { recursive: true });
        writeFileSync(join(pkg, "package.json"), JSON.stringify({
            name: "@earendil-works/pi-ai", type: "module",
            exports: { "./utils/*": { import: "./dist/utils/*.js" } },
        }));
        writeFileSync(join(pkg, "dist", "utils", "estimate.js"),
            "export const estimateContextTokens = () => ({ tokens: 17 });");
        const calls = [];
        const module = await loadNativePiEstimate(async specifier => {
            calls.push(specifier);
            if (specifier === "@earendil-works/pi-ai/utils/estimate") throw new Error("missing virtual module");
            return import(specifier);
        }, join(dir, "dist", "bundle", "cli.js"));
        assert.equal(module.estimateContextTokens({}).tokens, 17);
        assert.equal(calls.length, 3);
        assert.equal(calls[1], "node:module");
        assert.match(calls[2], /^file:/);
    } finally { rmSync(dir, { recursive: true, force: true }); }
});

test("a Pi without the required SDK stays unsupported", async () => {
    const original = new Error("unsupported SDK");
    await assert.rejects(loadNativePiEstimate(async () => { throw original; }, ""), error => error === original);
});
