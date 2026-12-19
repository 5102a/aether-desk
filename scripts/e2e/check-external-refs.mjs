#!/usr/bin/env node
import { runExternalReferenceCli } from "./lib/external-refs.mjs";

process.exitCode = runExternalReferenceCli();
