#!/usr/bin/env node
import { runAuditCli } from "./lib/pc-ux-audit.mjs";

process.exitCode = runAuditCli();
