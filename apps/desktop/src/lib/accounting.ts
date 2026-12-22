import type { CrossProjectWrap, ProjectSummary, Session } from "./types";

/** Link kind of a wrapper session (e.g. a T3 Code thread) pointing at the native session it drives. */
export const WRAPS_LINK = "wraps";

/** Own token total (`input + output`), `null` when either half is missing (never 0). */
export function ownTotal(s: Session): number | null {
  return s.input_tokens === null || s.output_tokens === null ? null : s.input_tokens + s.output_tokens;
}

/**
 * Wrapper-covered-once rule, TS port of
 * `convoylens_core::usage::covering_targets` / `covered_wrapper_ids`; both sides are checked
 * against the shared case table `crates/convoylens-core/tests/fixtures/wrapper_coverage_cases.json`.
 *
 * A row whose `wraps` links ALL resolve to OTHER rows of the same set is a second view of the
 * same measurement (a T3 Code thread mirroring the native Codex/Claude sessions it drives). Every
 * multi-session sum over `rows` counts the wrapped rows and skips the wrapper's own tokens and
 * costs; the wrapper stays visible with its own numbers. Each target must be measured
 * (`ownTotal !== null`) and must not itself be a wrapper with a resolved target in the set (so
 * chains and cycles never drop every member); an empty or self link never covers. If any link
 * does not cover, the wrapper counts in full: with partial coverage the covered share may count
 * twice (documented limit), but nothing is ever undercounted. Returns
 * `wrapper id -> wrapped target ids` (non-empty, deduplicated).
 *
 * "The set" is always the members of the sum in question (a tree subtree, a project, the view).
 * Breakdowns of one total into parts (by source/project/model) decide coverage on the whole set,
 * so their parts add up to that total.
 */
export function coveringTargets(rows: readonly Session[]): Map<string, string[]> {
  const ids = new Set(rows.map((r) => r.id));
  const resolves = (row: Session, id: string) => id !== "" && id !== row.id && ids.has(id);
  // Every `wraps` link of each row (a row without such links is no wrapper).
  const links = rows.map((row) => (row.links ?? []).filter((l) => l.kind === WRAPS_LINK).map((l) => l.id));
  const wrappers = new Set(rows.filter((row, i) => links[i].some((t) => resolves(row, t))).map((r) => r.id));
  const measured = new Set(rows.filter((r) => ownTotal(r) !== null).map((r) => r.id));
  const out = new Map<string, string[]>();
  rows.forEach((row, i) => {
    const targets = links[i];
    const allCover =
      targets.length > 0 && targets.every((t) => resolves(row, t) && !wrappers.has(t) && measured.has(t));
    if (allCover) out.set(row.id, [...new Set([...(out.get(row.id) ?? []), ...targets])]);
  });
  return out;
}

/** IDs of the wrapper rows a multi-session sum over `rows` must skip (see {@link coveringTargets}). */
export function coveredWrapperIds(rows: readonly Session[]): Set<string> {
  return new Set(coveringTargets(rows).keys());
}

/** `rows` without the covered wrappers: the rows a multi-session sum over `rows` counts. */
export function countedRows(rows: readonly Session[]): Session[] {
  const covered = coveredWrapperIds(rows);
  return covered.size === 0 ? [...rows] : rows.filter((r) => !covered.has(r.id));
}

/**
 * Wrapper rows of project `name` that count in its own sums (not all wrapped targets inside the
 * project) although they are covered over `allRows`; lists the other projects holding their
 * wrapped sessions. Mirrors the backend `ProjectSummary.cross_project_wraps`.
 */
export function crossProjectWraps(
  name: string,
  members: readonly Session[],
  allRows: readonly Session[],
): CrossProjectWrap[] {
  const global = coveringTargets(allRows);
  if (global.size === 0) return [];
  const local = coveredWrapperIds(members);
  const projectOf = new Map(allRows.map((r) => [r.id, r.project ?? ""]));
  const out: CrossProjectWrap[] = [];
  for (const s of members) {
    const targets = global.get(s.id);
    if (!targets || local.has(s.id)) continue;
    const projects = [
      ...new Set(targets.map((t) => projectOf.get(t)).filter((p): p is string => p !== undefined)),
    ]
      .filter((p) => p !== name)
      .sort();
    if (projects.length > 0) out.push({ target_projects: projects, tokens: ownTotal(s) });
  }
  return out;
}

export interface ProjectTotals {
  sessions: number;
  tokens: number;
  measurable: number;
  totalCount: number;
  activeProjects: number;
}

/**
 * KPI totals over several project summaries. Each summary already counts a wrapper once inside
 * its project; a wrapper whose wrapped sessions sit in other projects is dropped here only when
 * ALL of those projects are part of `scope` (`cross_project_wraps`), so the total counts every
 * measurement once and never loses one (partial coverage counts the wrapper in full).
 * `sessions` stays the plain number of visible rows.
 */
export function projectTotals(scope: readonly ProjectSummary[]): ProjectTotals {
  const names = new Set(scope.map((p) => p.name));
  const out: ProjectTotals = { sessions: 0, tokens: 0, measurable: 0, totalCount: 0, activeProjects: 0 };
  for (const p of scope) {
    out.sessions += p.sessions;
    out.tokens += p.breakdown.total;
    out.measurable += p.breakdown.measurable;
    out.totalCount += p.breakdown.count;
    if (p.running + p.open > 0) out.activeProjects += 1;
    for (const w of p.cross_project_wraps) {
      if (!w.target_projects.every((t) => names.has(t))) continue;
      out.totalCount -= 1;
      if (w.tokens !== null) {
        out.tokens -= w.tokens;
        out.measurable -= 1;
      }
    }
  }
  return out;
}
