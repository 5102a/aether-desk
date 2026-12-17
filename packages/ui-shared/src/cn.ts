import { twMerge } from "tailwind-merge";

/** Merge Tailwind CSS v4 class names safely across Web (HeroUI v3) and RN (Uniwind). */
export function cn(...inputs: Array<string | false | null | undefined>): string {
  return twMerge(inputs.filter(Boolean).join(" "));
}
