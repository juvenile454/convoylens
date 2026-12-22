// @vitest-environment node
import { readFileSync, readdirSync, statSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

// Vitest strips CSS imports (also with ?raw), so the shipped stylesheet is read from disk.
const css = readFileSync(new URL("../index.css", import.meta.url), "utf8");

// Contrast table: computed from the shipped design tokens in index.css.
// Informative text >= 4.5:1; control borders and focus ring >= 3:1 against the relevant neighbour.

function tokens(): Record<string, string> {
  const out: Record<string, string> = {};
  for (const m of css.matchAll(/--([\w-]+):\s*(#[0-9a-fA-F]{6})\b/g)) out[m[1]] = m[2];
  return out;
}

function luminance(hex: string): number {
  const [r, g, b] = [1, 3, 5].map((i) => {
    const c = parseInt(hex.slice(i, i + 2), 16) / 255;
    return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

function ratio(a: string, b: string): number {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (hi + 0.05) / (lo + 0.05);
}

const T = tokens();
const SURFACES = ["bg-app", "bg-panel", "bg-raised", "bg-hover", "bg-selected"];

describe("Design token contrast table", () => {
  it("parses all required tokens from index.css", () => {
    for (const name of [
      ...SURFACES,
      "text-1",
      "text-2",
      "text-3",
      "focus-ring",
      "border-control",
      "border-control-hi",
      "state-running",
      "state-running-bg",
      "state-warn",
      "state-warn-bg",
      "state-error",
      "state-error-bg",
    ]) {
      expect(T[name], name).toMatch(/^#[0-9a-fA-F]{6}$/);
    }
  });

  it.each(["text-1", "text-2", "text-3", "state-running", "state-warn", "state-error"])(
    "%s stays >= 4.5:1 on every surface incl. hover and selection",
    (fg) => {
      for (const bg of SURFACES) expect(ratio(T[fg], T[bg]), `${fg} on ${bg}`).toBeGreaterThanOrEqual(4.5);
    },
  );

  it("state text stays >= 4.5:1 on its own tinted background", () => {
    for (const s of ["running", "warn", "error"]) {
      expect(ratio(T[`state-${s}`], T[`state-${s}-bg`])).toBeGreaterThanOrEqual(4.5);
    }
  });

  it("focus ring stays >= 3:1 on every surface", () => {
    for (const bg of SURFACES) expect(ratio(T["focus-ring"], T[bg]), bg).toBeGreaterThanOrEqual(3);
  });

  it("control borders stay >= 3:1 (regular on unselected surfaces, -hi on selection)", () => {
    for (const bg of ["bg-app", "bg-panel", "bg-raised", "bg-hover"]) {
      expect(ratio(T["border-control"], T[bg]), bg).toBeGreaterThanOrEqual(3);
    }
    expect(ratio(T["border-control-hi"], T["bg-selected"])).toBeGreaterThanOrEqual(3);
  });

  it("decorative text token stays below 4.5:1 and is therefore reserved for dividers/disabled decoration", () => {
    // --text-decor (#5a6779 ~ 3.2:1) must not be used for informative text.
    expect(ratio(T["text-decor"], T["bg-panel"])).toBeLessThan(4.5);
  });

  it("font-size tokens are applied with the length: type hint, never as colour-resolving arbitrary values", () => {
    // Tailwind v4 resolves an arbitrary text value holding only a CSS variable to `color:`, not
    // `font-size:`. Size tokens must therefore always carry the `length:` type hint.
    const offenders: string[] = [];
    const walk = (dir: string) => {
      for (const entry of readdirSync(dir)) {
        const full = join(dir, entry);
        if (statSync(full).isDirectory()) walk(full);
        else if (/\.tsx?$/.test(entry) && !full.includes(`${join("src", "test")}`)) {
          if (/text-\[var\(--font-/.test(readFileSync(full, "utf8"))) offenders.push(full);
        }
      }
    };
    walk(fileURLToPath(new URL("..", import.meta.url)));
    expect(offenders).toEqual([]);
  });

  it("restricts the 11px axis token to the chart and timeline axes", () => {
    const allowed = new Set(["AnalyticsView.tsx", "Timeline.tsx"]);
    const misuse: string[] = [];
    const walk = (dir: string) => {
      for (const entry of readdirSync(dir)) {
        const full = join(dir, entry);
        if (statSync(full).isDirectory()) {
          if (entry !== "test") walk(full);
        } else if (/\.tsx$/.test(entry) && !allowed.has(entry)) {
          if (readFileSync(full, "utf8").includes("var(--font-axis)")) misuse.push(entry);
        }
      }
    };
    walk(fileURLToPath(new URL("..", import.meta.url)));
    expect(misuse).toEqual([]);
  });
});
