#!/usr/bin/env node
import { runMcpHubStdio } from "./mcp.js";

runMcpHubStdio().catch((err) => {
  console.error(err instanceof Error ? err.message : String(err));
  process.exit(1);
});
