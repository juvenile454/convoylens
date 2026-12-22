import { describe, expect, it } from "vitest";
import { sanitizeErrorMessage as fromEmptyState } from "../lib/emptyState";
import { redactHomePaths, sanitizeErrorMessage } from "../lib/format";

// User-name segments after `Users`/`home` are redacted completely. Every
// path and name is SYNTHETIC.
describe("sanitizeErrorMessage leaves no part of a user name", () => {
  it.each([
    [String.raw`C:\Users\Jean O'CANARY\file`, String.raw`~\file`],
    [String.raw`C:\Users\O'Connor\file`, String.raw`~\file`],
    [String.raw`C:\Users\Max von der CANARY\abc`, String.raw`~\abc`],
    [String.raw`C:\Users\Max CANARY failed to load file`, "~"],
    [String.raw`C:\Users\John Smith\file`, String.raw`~\file`],
    ["/home/Élodie/dir", "~/dir"],
    // Apostrophes, several spaces, Unicode, all separators and the WSL/Unix forms.
    ["/home/d'Artagnan  Fils/x", "~/x"],
    ["/Users/Anne-Marie O'Neil", "~"],
    [String.raw`c:/users/Ünal  Çelik/x`, "~/x"],
    [String.raw`\\?\C:\Users\O'Brien Jr\x`, String.raw`~\x`],
    ["/mnt/c/Users/Max von der CANARY/proj", "~/proj"],
    // A delimiter ends the name; everything before it is replaced.
    [String.raw`C:\Users\O'Connor: access denied`, "~: access denied"],
    [String.raw`open "C:\Users\Max von der CANARY" failed`, `open "~" failed`],
    ["a /home/x y\nnext line", "a ~\nnext line"],
  ])("%s", (input, expected) => {
    const out = sanitizeErrorMessage(`Error: ${input}`);
    expect(out).toBe(expected);
    expect(fromEmptyState(`Error: ${input}`)).toBe(expected);
  });

  it("never keeps a name part, also after several words or at the end", () => {
    const names = ["O'Connor", "Max von der CANARY", "Jean O'CANARY", "d'Artagnan  Fils", "Élodie"];
    for (const name of names) {
      for (const template of [
        `C:\\Users\\${name}\\x`,
        `C:/Users/${name}`,
        `/home/${name}/x`,
        `/Users/${name}`,
        `/mnt/c/Users/${name}/x`,
        `\\\\?\\C:\\Users\\${name}\\x`,
      ]) {
        const out = sanitizeErrorMessage(`Error: cannot read ${template}`);
        for (const part of name.split(/[\s']+/).filter((p) => p.length > 1)) {
          expect(out, `${template} -> ${out}`).not.toContain(part);
        }
        expect(out.startsWith("cannot read ~")).toBe(true);
      }
    }
  });

  it("stays idempotent", () => {
    const once = redactHomePaths(String.raw`C:\Users\O'Connor\x and /home/Max von der Name/y`);
    expect(once).toBe(String.raw`~\x and ~/y`);
    expect(redactHomePaths(once)).toBe(once);
  });
});
