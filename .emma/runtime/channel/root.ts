import {
  configureEmmaChannelStore,
  EMMA_CHANNEL_PROJECT,
} from "./store-adapter.js";

export const EMMA_CHANNEL_PROJECT_KEY = EMMA_CHANNEL_PROJECT;

export function configureEmmaChannelRoot(projectRoot: string): {
  storeRoot: string;
  projectKey: string;
} {
  const configured = configureEmmaChannelStore(projectRoot);
  return { storeRoot: configured.root, projectKey: configured.projectKey };
}
