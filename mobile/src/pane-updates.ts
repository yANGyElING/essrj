type Write = (bytes: Uint8Array, parsed: () => void) => void;

/** Serialize xterm writes and pane events. A write finishes when parsed, not
 * when xterm accepts it. Keep this queue across reconnects so a new replay's
 * reset cannot overtake a write already submitted by the previous stream. */
export function orderedPaneUpdates(write: Write) {
  let tail = Promise.resolve();
  const enqueue = (current: () => boolean, apply: () => void | Promise<void>) => {
    tail = tail.then(() => {
      if (current()) return apply();
    });
  };
  return {
    output(current: () => boolean, replay: () => void, bytes: Uint8Array) {
      enqueue(current, () => {
        replay();
        return new Promise<void>((parsed) => write(bytes, parsed));
      });
    },
    event: enqueue,
  };
}
