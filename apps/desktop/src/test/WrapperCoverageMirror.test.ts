import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import {
  countedRows,
  coveredWrapperIds,
  crossProjectWraps,
  ownTotal,
  projectTotals,
} from "../lib/accounting";
import { breakdownOf, buildSyntheticPreviewPayload } from "../lib/syntheticPreview";
import type { ProjectSummary, Session } from "../lib/types";

// A wrapper is covered only if EVERY `wraps` link resolves to another
// measured, non-wrapper row of the same set; otherwise it counts in full (partial coverage may
// count the covered share twice, never less). The case table is shared with the Rust test
// `crates/convoylens-core/tests/wrapper_partial_coverage.rs`. All rows are SYNTHETIC.

interface CaseRow {
  id: string;
  input: number | null;
  output: number | null;
  wraps: string[];
}
interface Case {
  name: string;
  rows: CaseRow[];
  covered: string[];
  total: number;
}

const CASES: Case[] = JSON.parse(
  readFileSync(
    join(process.cwd(), "..", "..", "crates", "convoylens-core", "tests", "fixtures", "wrapper_coverage_cases.json"),
    "utf8",
  ),
).cases;

const NOW = 1_796_918_400;

function baseRow(): Session {
  const stack = [...buildSyntheticPreviewPayload().tree];
  while (stack.length) {
    const n = stack.pop()!;
    if (n.row) return n.row;
    stack.push(...n.children);
  }
  throw new Error("synthetic preview has no rows");
}

function row(id: string, input: number | null, output: number | null, wraps: string[], project = "proj-a"): Session {
  return {
    ...baseRow(),
    id,
    source: id.startsWith("t3-code:") ? "T3 Code" : "Codex",
    parent_id: null,
    root_id: id,
    relation: null,
    status: "idle",
    live: false,
    project,
    input_tokens: input,
    output_tokens: output,
    cache_read_tokens: null,
    cache_write_tokens: null,
    cost_usd: null,
    started_at: NOW - 900,
    updated_at: NOW - 600,
    ended_at: NOW - 600,
    usage_buckets: input !== null && output !== null ? [[NOW - 600, input + output]] : null,
    links: wraps.length > 0 ? wraps.map((id) => ({ kind: "wraps", id })) : null,
  };
}

const caseRows = (c: Case) => c.rows.map((r) => row(r.id, r.input, r.output, r.wraps));
const total = (rows: Session[]) => countedRows(rows).reduce((sum, r) => sum + (ownTotal(r) ?? 0), 0);

describe("wrapper coverage: shared case table (mirror of the Rust rule)", () => {
  it("has the shared cases", () => {
    expect(CASES.length).toBeGreaterThanOrEqual(10);
  });

  it.each(CASES.map((c) => [c.name, c] as const))("%s", (_name, c) => {
    const rows = caseRows(c);
    expect([...coveredWrapperIds(rows)].sort()).toEqual([...c.covered].sort());
    expect(total(rows)).toBe(c.total);
    expect(total([...rows].reverse())).toBe(c.total);
    expect(breakdownOf(rows).total).toBe(c.total);
  });
});

const WRAP = "t3-code:default:wrap";
const NATIVE = "codex:default:native";
const SECOND = "codex:default:second";

function projectSummary(name: string, total: number, cross: ProjectSummary["cross_project_wraps"]): ProjectSummary {
  return {
    name,
    display_path: `/synthetic/${name}`,
    sessions: 1,
    subagents: 0,
    running: 0,
    open: 0,
    sources: ["Codex"],
    models: [],
    breakdown: {
      fresh_input: 0,
      unclassified_input: total,
      cache_read: 0,
      cache_write: 0,
      output: 0,
      total,
      cache_share: null,
      cache_fraction: null,
      measurable: 1,
      cache_measurable: 0,
      count: 1,
    },
    cost_usd: null,
    estimated_cost_usd: null,
    lines_added: null,
    lines_removed: null,
    latest: NOW - 600,
    cross_project_wraps: cross,
  };
}

describe("wrapper coverage across projects (partial coverage)", () => {
  it("crossProjectWraps names every other target project, and none when a target is missing", () => {
    const wrap = row(WRAP, 300, 50, [SECOND, NATIVE], "proj-a");
    const native = row(NATIVE, 100, 20, [], "proj-a");
    const second = row(SECOND, 200, 30, [], "proj-b");
    const all = [wrap, native, second];
    expect(crossProjectWraps("proj-a", [wrap, native], all)).toEqual([
      { target_projects: ["proj-b"], tokens: 350 },
    ]);
    expect(crossProjectWraps("proj-a", [wrap, native], [wrap, native])).toEqual([]);
  });

  it("projectTotals drops a wrapper only when ALL its target projects are in scope", () => {
    // Wrapper 300/50 in proj-a wraps sessions in proj-b (100/20) and proj-c (200/30).
    const a = projectSummary("proj-a", 350, [{ target_projects: ["proj-b", "proj-c"], tokens: 350 }]);
    const b = projectSummary("proj-b", 120, []);
    const c = projectSummary("proj-c", 230, []);
    expect(projectTotals([a, b, c])).toMatchObject({ tokens: 350, measurable: 2, totalCount: 2 });
    // proj-c out of scope: its 230 are only in the wrapper; never drop it (470, not 120).
    expect(projectTotals([a, b])).toMatchObject({ tokens: 470, measurable: 2, totalCount: 2 });
    expect(projectTotals([a])).toMatchObject({ tokens: 350, measurable: 1, totalCount: 1 });
  });
});
