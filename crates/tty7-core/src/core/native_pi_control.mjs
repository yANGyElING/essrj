import { randomUUID as nativeUUID } from "node:crypto";
import { lstatSync as nativeStat, mkdirSync as nativeMkdir, readFileSync as nativeRead, renameSync as nativeRename, rmSync as nativeRemove, writeFileSync as nativeWrite } from "node:fs";
import { join as nativeJoin } from "node:path";

// Separate from managed v3: native observations can never acknowledge a managed command.
export class NativeControlError extends Error {
    constructor(code) { super(`tty7 native Pi: ${code}`); this.code = code; }
}

function nativeJson(path, optional = false) {
    try {
        if (nativeStat(path).size > 4 * 1024 * 1024) throw new NativeControlError("control-file-too-large");
        return JSON.parse(nativeRead(path, "utf8"));
    } catch (error) {
        if (optional && error.code === "ENOENT") return undefined;
        throw error instanceof NativeControlError ? error : new NativeControlError("invalid-control-file");
    }
}

function nativePut(path, value) {
    const temporary = `${path}.${nativeUUID()}.tmp`;
    try {
        nativeWrite(temporary, JSON.stringify(value), { mode: 0o600, flag: "wx" });
        nativeRename(temporary, path);
    } catch { throw new NativeControlError("control-write-failed"); }
    finally { nativeRemove(temporary, { force: true }); }
}

function nativeAlive(pid) {
    if (!Number.isSafeInteger(pid) || pid <= 0) throw new NativeControlError("invalid-owner");
    try { process.kill(pid, 0); return true; }
    catch (error) {
        if (error.code === "ESRCH") return false;
        throw new NativeControlError("owner-status-unknown");
    }
}

export class NativeControl {
    constructor({ directory, paneId, instanceId = nativeUUID() }) {
        if (!Number.isSafeInteger(Number(paneId)) || Number(paneId) <= 0 || !/^[a-zA-Z0-9_-]{1,128}$/.test(instanceId)) {
            throw new NativeControlError("invalid-identity");
        }
        this.directory = directory;
        this.paneId = Number(paneId);
        this.instanceId = instanceId;
        this.sequence = 0;
    }

    path(kind) { return nativeJoin(this.directory, `client-${kind}-${this.paneId}`); }

    lock(action) {
        try { nativeMkdir(this.path("guard"), { mode: 0o700 }); }
        catch { throw new NativeControlError("instance-lifecycle-busy"); }
        try { return action(); }
        finally { nativeRemove(this.path("guard"), { recursive: true, force: true }); }
    }

    start() {
        nativeMkdir(this.directory, { recursive: true, mode: 0o700 });
        this.lock(() => {
            const previous = nativeJson(this.path("owner"), true);
            if (previous && (previous.v !== 1 || previous.paneId !== this.paneId || typeof previous.active !== "boolean")) {
                throw new NativeControlError("invalid-owner");
            }
            if (previous?.active && nativeAlive(previous.pid)) throw new NativeControlError("instance-already-running");
            nativePut(this.path("owner"), { v: 1, paneId: this.paneId, instanceId: this.instanceId, pid: process.pid, active: true });
            this.started = true;
        });
        return this;
    }

    assertCurrent() {
        const owner = nativeJson(this.path("owner"));
        if (!this.started || this.closed || owner.v !== 1 || owner.paneId !== this.paneId || owner.instanceId !== this.instanceId || owner.pid !== process.pid || !owner.active) {
            throw new NativeControlError("instance-not-current");
        }
    }

    publish({ model, thinking, busy = false, status = "observed", commandId, error }) {
        this.assertCurrent();
        // Deliberately project fields: neither model baseUrl/headers nor request data belong here.
        const state = {
            v: 1, kind: "pi", source: "native", paneId: this.paneId,
            instanceId: this.instanceId, pid: process.pid, sequence: ++this.sequence,
            updatedAt: Date.now(), capabilities: ["select-model"],
            actual: { provider: String(model?.provider ?? ""), id: String(model?.id ?? ""), thinking: String(thinking ?? "off") },
            busy, status, ...(commandId ? { commandId } : {}), ...(error ? { error } : {}),
        };
        nativePut(this.path("state"), state);
        this.state = state;
        return state;
    }

    heartbeat() {
        this.assertCurrent();
        if (this.state) nativePut(this.path("state"), { ...this.state, updatedAt: Date.now() });
    }

    command() {
        this.assertCurrent();
        const command = nativeJson(this.path("command"), true);
        if (!command) return undefined;
        if (command.v !== 1 || command.paneId !== this.paneId || command.instanceId !== this.instanceId
            || typeof command.commandId !== "string" || !/^[a-zA-Z0-9_-]{1,128}$/.test(command.commandId)
            || !Number.isSafeInteger(command.baseSequence) || command.baseSequence < 1
            || typeof command.provider !== "string" || typeof command.id !== "string" || !command.id.trim()) {
            throw new NativeControlError("invalid-command");
        }
        return command;
    }

    close() {
        if (!this.started || this.closed) return;
        this.lock(() => {
            const owner = nativeJson(this.path("owner"));
            if (owner.instanceId !== this.instanceId || owner.pid !== process.pid) return;
            const state = nativeJson(this.path("state"), true);
            if (state?.instanceId === this.instanceId) nativeRemove(this.path("state"), { force: true });
            nativePut(this.path("owner"), { ...owner, active: false });
        });
        this.closed = true;
    }
}
