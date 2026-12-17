#!/usr/bin/env node
/**
 * Offline verifier ensuring design/DESIGN.md, design/design-tokens.json,
 * design/tokens.css, OpenDesign mirrors, and @aetherdesk/tokens stay strictly synchronized.
 */
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, "../../..");

const rootJsonPath = path.join(repoRoot, "design/design-tokens.json");
const openDesignJsonPath = path.join(
  repoRoot,
  "design/opendesign/aetherdesk-fusion-spatial-bento/design-tokens.json",
);
const rootDesignMdPath = path.join(repoRoot, "design/DESIGN.md");
const openDesignMdPath = path.join(
  repoRoot,
  "design/opendesign/aetherdesk-fusion-spatial-bento/DESIGN.md",
);
const rootTokensCssPath = path.join(repoRoot, "design/tokens.css");
const openDesignTokensCssPath = path.join(
  repoRoot,
  "design/opendesign/aetherdesk-fusion-spatial-bento/tokens.css",
);
const themeCssPath = path.join(repoRoot, "packages/tokens/src/theme.css");
const tokensTsPath = path.join(repoRoot, "packages/tokens/src/index.ts");

const errors = [];

const rootJson = JSON.parse(fs.readFileSync(rootJsonPath, "utf8"));
const openDesignJson = JSON.parse(fs.readFileSync(openDesignJsonPath, "utf8"));

if (JSON.stringify(rootJson) !== JSON.stringify(openDesignJson)) {
  errors.push(
    "design/design-tokens.json and design/opendesign/.../design-tokens.json have drifted apart",
  );
}

const rootMd = fs.readFileSync(rootDesignMdPath, "utf8");
const openMd = fs.readFileSync(openDesignMdPath, "utf8");
if (rootMd !== openMd) {
  errors.push("design/DESIGN.md and design/opendesign/.../DESIGN.md have drifted apart");
}

const rootCss = fs.readFileSync(rootTokensCssPath, "utf8");
const openCss = fs.readFileSync(openDesignTokensCssPath, "utf8");
if (rootCss !== openCss) {
  errors.push("design/tokens.css and design/opendesign/.../tokens.css have drifted apart");
}

const meta = rootJson.meta;
if (meta?.iconLibrary?.name !== "Phosphor Icons Regular") {
  errors.push(`Expected Phosphor Icons Regular icon library, got: ${meta?.iconLibrary?.name}`);
}

const weights = meta?.weights ?? {};
if (weights.regular !== 400 || weights.medium !== 500 || weights.semibold !== 600) {
  errors.push(`Invalid 3-tier weights in design-tokens.json: ${JSON.stringify(weights)}`);
}
for (const [k, v] of Object.entries(weights)) {
  if (typeof v !== "number" || v > 600) {
    errors.push(`Forbidden heavy weight '${k}: ${v}' (max 600 SemiBold)`);
  }
}

const css = fs.readFileSync(themeCssPath, "utf8");
const ts = fs.readFileSync(tokensTsPath, "utf8");

const requiredCssPairs = [
  [`--ctrl-h-xs: ${meta.controlScale.xs.height}px`, "xs height"],
  [`--ctrl-h-sm: ${meta.controlScale.sm.height}px`, "sm height"],
  [`--ctrl-h-md: ${meta.controlScale.md.height}px`, "md height"],
  [`--ctrl-h-lg: ${meta.controlScale.lg.height}px`, "lg height"],
  [`--ctrl-h-lg-mobile: ${meta.controlScale.lg.mobileHeight}px`, "lg mobileHeight"],
  [`--gap-inline: ${meta.spacing.inlineIconText}px`, "inline gap"],
  [`--gap-control: ${meta.spacing.siblingControls}px`, "control gap"],
  [`--gap-grid: ${meta.spacing.bentoGridGap}px`, "grid gap"],
  [`--gap-grid-mobile: ${meta.spacing.bentoGridGapMobile}px`, "mobile grid gap"],
  [`--pad-card-sm: ${meta.spacing.cardPadSm}px`, "cardPadSm"],
  [`--pad-card-lg: ${meta.spacing.cardPadLg}px`, "cardPadLg"],
  [`--gap-section: ${meta.spacing.sectionGap}px`, "sectionGap"],
];

for (const [needle, label] of requiredCssPairs) {
  if (!css.includes(needle)) {
    errors.push(`packages/tokens/src/theme.css missing ${label} token (${needle})`);
  }
  if (!rootCss.includes(needle)) {
    errors.push(`design/tokens.css missing ${label} token (${needle})`);
  }
}

if (!rootCss.includes("color-scheme: only dark")) {
  errors.push("design/tokens.css must isolate always-dark surfaces via color-scheme: only dark");
}

if (!ts.includes('name: "Phosphor Icons Regular"')) {
  errors.push("packages/tokens/src/index.ts must reference Phosphor Icons Regular");
}

if (!meta?.finalApprovedEdition?.id) {
  errors.push("design/design-tokens.json must define meta.finalApprovedEdition");
}

if (!Array.isArray(meta?.finalistEditions) || meta.finalistEditions.length !== 3) {
  errors.push("design/design-tokens.json must define all 3 finalist editions (F1-F3)");
}

if (!Array.isArray(meta?.prototypeEditions) || meta.prototypeEditions.length !== 5) {
  errors.push("design/design-tokens.json must define all 5 official prototype editions (V1-V5)");
}

if (errors.length > 0) {
  console.error("FAIL [verify-tokens]:");
  for (const err of errors) {
    console.error(`  - ${err}`);
  }
  process.exit(1);
}

console.log(
  "PASS [verify-tokens] Unified Design System v2.0 specs, OpenDesign mirrors, and CSS/TS bridges are synchronized.",
);
