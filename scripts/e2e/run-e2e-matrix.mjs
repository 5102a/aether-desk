#!/usr/bin/env node
import { runCli } from "./lib/e2e-core.mjs";

process.exitCode = runCli();
