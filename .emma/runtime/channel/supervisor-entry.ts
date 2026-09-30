import process from "node:process";

import { runSupervisor } from "./upstream/cli/supervisor.js";

const [channelName, workerName, configPath] = process.argv.slice(2);
if (!channelName || !workerName || !configPath) {
  process.stderr.write(
    "Usage: channel-supervisor <channel> <worker> <config-path>\n",
  );
  process.exit(2);
}

runSupervisor(channelName, workerName, configPath).catch((error) => {
  process.stderr.write(
    `[emma-channel-supervisor] ${error instanceof Error ? error.stack ?? error.message : String(error)}\n`,
  );
  process.exit(1);
});
