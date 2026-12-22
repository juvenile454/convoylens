import { describe, expect, it } from "vitest";
import { sanitizeErrorMessage as fromEmptyState } from "../lib/emptyState";
import { redactHomePaths, sanitizeErrorMessage } from "../lib/format";

// One sanitizer for every error toast / empty state. All paths are SYNTHETIC.
describe("sanitizeErrorMessage", () => {
  it("is the same function in emptyState and format", () => {
    expect(fromEmptyState).toBe(sanitizeErrorMessage);
  });

  it.each([
    ["Permission denied on /home/alice/.claude/db", "Permission denied on ~/.claude/db"],
    ["open /Users/bob/Library/x failed", "open ~/Library/x failed"],
    ["open /users/bob/x", "open ~/x"],
    ["open /HOME/bob/x", "open ~/x"],
    [String.raw`denied C:\Users\alice\AppData\x.db`, String.raw`denied ~\AppData\x.db`],
    [String.raw`denied c:\users\alice\x`, String.raw`denied ~\x`],
    [String.raw`denied C:/Users/alice/x`, "denied ~/x"],
    [String.raw`mixed C:\Users/alice\x`, String.raw`mixed ~\x`],
    [String.raw`verbatim \\?\C:\Users\alice\x`, String.raw`verbatim ~\x`],
    [String.raw`device \\.\C:\Users\alice\x`, String.raw`device ~\x`],
    ["wsl /mnt/c/Users/alice/proj", "wsl ~/proj"],
    ["wsl /mnt/d/users/alice", "wsl ~"],
    // Unicode user names.
    ["at /home/jörg/x", "at ~/x"],
    [String.raw`at C:\Users\Jürgen Ä\proj`, String.raw`at ~\proj`],
    [String.raw`at C:\Users\用户\proj`, String.raw`at ~\proj`],
    ["at /Users/émilie", "at ~"],
    // Profile folder with a space, followed by more message words.
    [String.raw`C:\Users\John Smith\a.db is locked`, String.raw`~\a.db is locked`],
    // Words after a trailing name are redacted with it (a spaced name cannot be told apart).
    [String.raw`failed at C:\Users\bob while reading`, "failed at ~"],
    [String.raw`failed at C:\Users\bob: denied`, "failed at ~: denied"],
    [String.raw`cannot open C:\Users\John Smith`, "cannot open ~"],
    [`open "C:\\Users\\John Smith" failed`, `open "~" failed`],
    // Several paths in one message.
    [
      String.raw`copy /home/a/x to C:\Users\b\y and /mnt/c/Users/c/z`,
      String.raw`copy ~/x to ~\y and ~/z`,
    ],
    // Quoted paths keep their quotes.
    [`open "/home/alice/x" failed`, `open "~/x" failed`],
    // No home path: unchanged.
    ["disk busy", "disk busy"],
    ["/var/lib/x and D:\\data\\x", "/var/lib/x and D:\\data\\x"],
  ])("redacts %s", (input, expected) => {
    expect(sanitizeErrorMessage(input)).toBe(expected);
  });

  it("never leaves a user name behind", () => {
    // No part of a name survives, also at the very end of a message (`/Users/John Smith`).
    const names = ["alice", "jörg", "John Smith", "用户", "Ädam"];
    for (const name of names) {
      for (const template of [
        `/home/${name}/x`,
        `C:\\Users\\${name}\\x`,
        `c:/USERS/${name}/x`,
        `\\\\?\\C:\\Users\\${name}\\x`,
        `/mnt/c/Users/${name}/x`,
        `/Users/${name}`,
      ]) {
        const out = sanitizeErrorMessage(`Error: cannot read ${template}`);
        for (const part of name.split(" ")) expect(out).not.toContain(part);
        expect(out.startsWith("cannot read ~")).toBe(true);
      }
    }
  });

  it("keeps Error handling and the length cap", () => {
    expect(sanitizeErrorMessage(new Error("Error: disk busy"))).toBe("disk busy");
    expect(sanitizeErrorMessage(new Error("at /home/alice/x"))).toBe("at ~/x");
    expect(sanitizeErrorMessage(undefined)).toBe("Unknown error");
    expect(sanitizeErrorMessage("   ")).toBe("Unexpected error");
    const long = sanitizeErrorMessage(`/home/alice/${"x".repeat(400)}`);
    expect(long.length).toBe(238);
    expect(long.endsWith("…")).toBe(true);
    expect(long).not.toContain("alice");
  });

  it("redactHomePaths is idempotent", () => {
    const once = redactHomePaths(String.raw`C:\Users\alice\x /home/bob/y`);
    expect(redactHomePaths(once)).toBe(once);
  });
});
