#!/usr/bin/env node
import { runCollector } from "./lib/collectors.mjs";

process.exitCode = runCollector("pico", process.argv.slice(2));
