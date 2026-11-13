import { NativeControlError } from "./native_pi_control.mjs";

export function installNativePiBridge(pi, control, { refreshProviders = () => {}, interval = 250 } = {}) {
    let context;
    let busy = false;
    let applying;
    let pending;
    let consumed;
    let nativeSequence = 0;
    let queue = Promise.resolve();
    let closed = false;
    let journalIds = new Set();
    const modelEntries = () => {
        if (typeof context?.sessionManager?.getEntries !== "function") throw new NativeControlError("unsupported-selection-journal");
        return context.sessionManager.getEntries().filter(entry => entry.type === "model_change");
    };
    const baseline = () => { journalIds = new Set(modelEntries().map(entry => entry.id)); };
    const publish = (status = "observed", commandId, error) => control.publish({
        model: context?.model, thinking: pi.getThinkingLevel?.(), busy, status, commandId, error,
    });
    const observed = () => { nativeSequence = publish().sequence; };
    const readJournal = () => {
        let native = false;
        for (const entry of modelEntries()) {
            if (journalIds.has(entry.id)) continue;
            journalIds.add(entry.id);
            // setModel appends before emitting model_select, even for same-model selections.
            // Consume at most one matching entry for our one in-flight call; any additional
            // commit is an external operation and invalidates the queued command.
            if (applying && !applying.journalEntry && entry.provider === applying.provider && entry.modelId === applying.id) {
                applying.journalEntry = entry.id;
            } else native = true;
        }
        if (native) { pending = undefined; observed(); }
        return native;
    };
    const apply = async () => {
        // A running turn does not hold the selection back. Pi binds the model when
        // each request starts, so setting it now sends the next request (including
        // tool continuations) to the new model while the current stream finishes on
        // the old one — the behavior the sidebar had before the native bridge.
        if (!pending || !context || applying) return;
        const command = pending;
        pending = undefined;
        if (command.baseSequence < nativeSequence) { publish("superseded", command.commandId); return; }
        applying = command;
        try {
            refreshProviders();
            const model = context.modelRegistry.find(command.provider, command.id);
            if (!model) throw new NativeControlError("model-unavailable");
            const ok = await pi.setModel(model);
            readJournal();
            control.assertCurrent();
            // A native operation during an awaited setModel always invalidates this result.
            if (command.baseSequence < nativeSequence) { publish("superseded", command.commandId); return; }
            if (!ok || context.model?.provider !== command.provider || context.model?.id !== command.id) {
                throw new NativeControlError("selection-not-adopted");
            }
            publish("adopted", command.commandId);
        } catch (error) {
            publish("error", command.commandId, error instanceof NativeControlError ? error.code : "selection-failed");
        } finally { applying = undefined; }
    };
    const tick = async () => {
        if (closed || !context) return;
        control.assertCurrent();
        readJournal();
        refreshProviders();
        const command = control.command();
        if (command && command.commandId !== consumed) {
            consumed = command.commandId;
            if (command.baseSequence < nativeSequence) publish("superseded", command.commandId);
            else {
                pending = command;
                publish("waiting", command.commandId);
            }
        }
        await apply();
        control.heartbeat();
    };
    const enqueue = () => {
        queue = queue.then(tick).catch(error => {
            if (!closed && context && error instanceof NativeControlError && error.code !== "instance-not-current") {
                try { publish("error", consumed, error.code); } catch {}
            }
        });
        return queue;
    };
    const off = [];
    off.push(pi.on("session_start", (_event, ctx) => {
        context = ctx;
        if (!control.started) control.start();
        busy = !ctx.isIdle();
        pending = undefined;
        baseline();
        observed();
    }));
    off.push(pi.on("agent_start", (_event, ctx) => { context = ctx; busy = true; publish(); }));
    off.push(pi.on("agent_settled", (_event, ctx) => { context = ctx; busy = false; publish(); return enqueue(); }));
    off.push(pi.on("model_select", (event, ctx) => {
        context = ctx;
        const native = readJournal();
        if (applying && event.model?.provider === applying.provider && event.model?.id === applying.id) return;
        if (!native) { pending = undefined; observed(); }
    }));
    off.push(pi.on("thinking_level_select", (_event, ctx) => { context = ctx; publish(); }));
    const close = () => {
        closed = true;
        clearInterval(timer);
        for (const dispose of off) dispose?.();
        control.close();
    };
    off.push(pi.on("session_shutdown", close));
    const timer = setInterval(enqueue, interval);
    timer.unref?.();
    return { tick: enqueue, close };
}
