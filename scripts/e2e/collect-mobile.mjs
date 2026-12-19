#!/usr/bin/env node
import { runCollector } from "./lib/collectors.mjs";

process.exitCode = runCollector("android", process.argv.slice(2));
