export { piAdapter } from "./pi.js";
export type { PiRpcCtx } from "./pi.js";
export type {
  AdapterEvent,
  AdapterSideEffect,
  ParseResult,
  SupervisorView,
  WorkerAdapter,
  WorkerChild,
} from "./types.js";

import { piAdapter } from "./pi.js";

export type Provider = "pi";

export function getAdapter(provider: Provider = "pi") {
  if (provider !== "pi") {
    throw new Error(`Unsupported Emma Channel provider: ${String(provider)}`);
  }
  return piAdapter;
}
