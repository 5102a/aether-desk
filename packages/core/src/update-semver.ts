export const DEFAULT_UPDATE_MANIFEST_URL =
  "https://github.com/5102a/aether-desk/releases/latest/download/latest.json";

function parseSemverCore(raw: string): [number, number, number] {
  const cleaned = raw.trim().replace(/^[vV]/, "").split("-")[0] ?? "";
  const parts = cleaned.split(".");
  const major = Number.parseInt(parts[0] ?? "0", 10);
  const minor = Number.parseInt(parts[1] ?? "0", 10);
  const patch = Number.parseInt(parts[2] ?? "0", 10);
  return [
    Number.isFinite(major) ? major : 0,
    Number.isFinite(minor) ? minor : 0,
    Number.isFinite(patch) ? patch : 0,
  ];
}

/**
 * Returns true if `candidate` is strictly newer than `current` (comparing major.minor.patch).
 */
export function isNewerSemver(current: string, candidate: string): boolean {
  const [cMaj, cMin, cPat] = parseSemverCore(current);
  const [nMaj, nMin, nPat] = parseSemverCore(candidate);
  if (nMaj !== cMaj) return nMaj > cMaj;
  if (nMin !== cMin) return nMin > cMin;
  return nPat > cPat;
}
