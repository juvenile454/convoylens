import { describe, expect, it } from "vitest";
import { buildSyntheticPreviewPayload, syntheticPreviewScenario } from "../lib/syntheticPreview";
import { SOURCE_ORDER } from "../lib/format";
import type { Session, TreeNode } from "../lib/types";

function sessions(nodes: TreeNode[]): Session[] {
  return nodes.flatMap((n) => [...(n.row ? [n.row] : []), ...sessions(n.children)]);
}

describe("synthetic preview dataset (all values synthetic, internally consistent)", () => {
  const p = buildSyntheticPreviewPayload();
  const rows = sessions(p.tree);

  it("labels every session as Synthetic and spans 5 sources with one nested subagent", () => {
    expect(rows).toHaveLength(6);
    expect(rows.every((r) => r.title?.startsWith("Synthetic:"))).toBe(true);
    expect(new Set(rows.map((r) => r.source)).size).toBe(5);
    expect(rows.every((r) => r.git_branch === "main")).toBe(true);
    const parent = p.tree[0].children[0];
    expect(parent.row?.source).toBe("Claude Code");
    expect(parent.children).toHaveLength(1);
    expect(parent.children[0].row?.relation).toBe("subagent");
    expect(p.total_sessions).toBe(6);
    expect(p.filtered_count).toBe(6);
    expect(p.filtered_subagents).toBe(1);
  });

  it("keeps breakdown, projects and parent/child totals consistent (children never in parent own total)", () => {
    const total = rows.reduce((a, r) => a + r.input_tokens! + r.output_tokens!, 0);
    expect(p.breakdown.total).toBe(total);
    const b = p.breakdown;
    expect(b.fresh_input + b.cache_read + b.cache_write + b.output).toBe(b.total);
    expect(p.projects.map((x) => x.name).sort()).toEqual(["convoylens", "demo-api"]);
    expect(p.projects.reduce((a, x) => a + x.breakdown.total, 0)).toBe(b.total);
    expect(p.projects.reduce((a, x) => a + x.sessions, 0)).toBe(p.total_sessions);
    const parent = p.tree[0].children[0];
    expect(parent.stats.own_tokens).toBe(parent.row!.input_tokens! + parent.row!.output_tokens!);
    expect(parent.stats.subtree_tokens).toBe(
      parent.stats.own_tokens! + parent.children[0].stats.own_tokens!,
    );
  });

  it("derives hourly, daily and heatmap series from the same usage buckets", () => {
    for (const r of rows.filter((x) => x.usage_buckets)) {
      const sum = r.usage_buckets!.reduce((a, [, t]) => a + t, 0);
      expect(sum).toBe(r.input_tokens! + r.output_tokens!);
    }
    expect(p.daily_series.days).toHaveLength(14);
    expect(p.daily_series.days.filter((d) => Object.keys(d.by_source).length > 0).length).toBeGreaterThan(5);
    const heatSum = p.heatmap.grid.flat().reduce((a, b) => a + b, 0);
    expect(heatSum).toBe(p.heatmap.total_tokens);
    expect(p.heatmap.grid).toHaveLength(7);
    expect(p.bucket_coverage).toEqual([5, 6]);
    expect(p.daily_series.attributed_sources).toEqual(["Hermes"]);
    expect(p.hourly_tokens).toHaveLength(24);
  });

  it("exposes mixed detected / undetected adapters and rate-limit metadata", () => {
    expect(p.source_health.filter((h) => h.detected)).toHaveLength(5);
    expect(p.source_health.filter((h) => !h.detected).length).toBeGreaterThanOrEqual(3);
    expect(rows.filter((r) => r.rate_limit !== null).map((r) => r.source).sort()).toEqual([
      "Codex",
      "Hermes",
    ]);
    expect(p.cost_summary.rows_with_cost).toBe(2);
  });
});

describe("showcase scenario (documentation screenshots; all values synthetic)", () => {
  const p = buildSyntheticPreviewPayload("showcase");
  const rows = sessions(p.tree);
  const of = (source: string) => rows.filter((r) => r.source === source);

  it("is selected only by ?preview=showcase", () => {
    expect(syntheticPreviewScenario("?preview=showcase")).toBe("showcase");
    expect(syntheticPreviewScenario("?preview=review")).toBe("review");
    expect(syntheticPreviewScenario("?preview=other")).toBe("default");
    expect(syntheticPreviewScenario("")).toBe("default");
  });

  it("marks every session as synthetic by its ID and its paths", () => {
    expect(rows).toHaveLength(18);
    expect(new Set(rows.map((r) => r.id)).size).toBe(18);
    expect(rows.every((r) => r.id.includes(":syn-sc-"))).toBe(true);
    expect(rows.every((r) => r.path.startsWith("/synthetic/"))).toBe(true);
    expect(rows.every((r) => r.cwd === null || r.cwd.startsWith("/synthetic/"))).toBe(true);
    expect(p.total_sessions).toBe(18);
    expect(p.filtered_subagents).toBe(2);
  });

  it("shows a status only with the evidence its adapter would give", () => {
    const liveCapable = new Set(["Hermes", "Codex", "Claude Code", "Grok", "T3 Code", "Antigravity"]);
    const live = rows.filter((r) => r.live === true || r.status === "active");
    expect(live.every((r) => liveCapable.has(r.source))).toBe(true);
    expect(p.running_count).toBe(3);
    expect(p.open_count).toBe(1);

    // Running needs positive evidence: a busy registry entry, an open rollout with a running
    // turn, an unexpired turn lease.
    expect(
      rows.filter((r) => r.status === "active").map((r) => [r.source, r.evidence]),
    ).toEqual([
      ["Claude Code", "Claude process PID 4242 (busy)"],
      ["Codex", "rollout open by codex (PID 5120); turn running"],
      ["Hermes", "unexpired turn lease"],
    ]);
    // So does ended: a finished subagent, an archived rollout, a recorded end or shutdown.
    expect(
      rows
        .filter((r) => r.status === "ended")
        .map((r) => r.evidence)
        .sort(),
    ).toEqual([
      "recorded ended_at",
      "recorded session.shutdown event",
      "rollout archived by Codex (moved to archived_sessions)",
      "subagent finished (meta.json)",
    ]);
    // Everything else is recent within an hour and idle after it; a subagent gets no live flag.
    for (const r of rows.filter((x) => x.status !== "active" && x.status !== "ended")) {
      const age = p.collected_at - r.updated_at!;
      expect(r.status).toBe(age <= 3_600 ? "recent" : "idle");
    }
    expect(rows.filter((r) => r.parent_id !== null).every((r) => r.live === null)).toBe(true);
  });

  it("orders the tree like the core: running group first, then the fixed source order", () => {
    const keys = p.tree.map((g) => g.key);
    expect(keys[0]).toBe("__running__");
    const groups = keys.slice(1);
    expect(groups).toEqual(SOURCE_ORDER.filter((s) => groups.includes(s)));
    for (const g of p.tree.slice(1)) {
      const updated = g.children.map((c) => c.row!.updated_at!);
      expect(updated).toEqual([...updated].sort((a, b) => b - a));
    }
  });

  it("gives each agent only the fields its adapter reads", () => {
    // No title is read for Gemini CLI, Cline and Copilot CLI.
    for (const source of ["Gemini CLI", "Cline", "Copilot CLI"]) {
      expect(of(source).length).toBeGreaterThan(0);
      expect(of(source).every((r) => r.title === null)).toBe(true);
    }
    // Gemini CLI records neither cache writes nor a working directory.
    for (const r of of("Gemini CLI")) {
      expect(r.cache_write_tokens).toBeNull();
      expect(r.cache_read_tokens).not.toBeNull();
      expect(r.cwd).toBeNull();
      expect(r.project).toBeNull();
    }
    // Cursor exposes no model, tokens or cost.
    const cursor = of("Cursor")[0];
    expect([cursor.model, cursor.input_tokens, cursor.output_tokens, cursor.cost_usd]).toEqual([
      null,
      null,
      null,
      null,
    ]);
    // A recorded cost exists only where the agent stores one.
    const recording = new Set(["Claude Code", "Hermes", "OpenCode", "Cline", "Copilot CLI"]);
    expect(new Set(rows.filter((r) => r.cost_usd !== null).map((r) => r.source))).toEqual(recording);
    // Tool-call counts come from Hermes only; a rate limit from Codex only.
    expect(new Set(rows.filter((r) => r.tool_call_count !== null).map((r) => r.source))).toEqual(
      new Set(["Hermes"]),
    );
    expect(new Set(rows.filter((r) => r.rate_limit !== null).map((r) => r.source))).toEqual(
      new Set(["Codex"]),
    );
    // Hermes and Cursor have no 5-minute usage buckets.
    expect(
      new Set(rows.filter((r) => r.usage_buckets === null).map((r) => r.source)),
    ).toEqual(new Set(["Hermes", "Cursor"]));
  });

  it("keeps missing token data missing and every sum consistent", () => {
    const measured = rows.filter((r) => r.input_tokens !== null);
    expect(measured).toHaveLength(17);
    const b = p.breakdown;
    expect(b.count).toBe(rows.length);
    expect(b.measurable).toBe(measured.length);
    expect(b.total).toBe(measured.reduce((a, r) => a + r.input_tokens! + r.output_tokens!, 0));
    // Input without a full cache split (Gemini CLI) is counted as unclassified, never guessed.
    expect(b.unclassified_input).toBe(of("Gemini CLI").reduce((a, r) => a + r.input_tokens!, 0));
    expect(b.cache_measurable).toBe(15);
    expect(b.fresh_input + b.unclassified_input + b.cache_read + b.cache_write + b.output).toBe(
      b.total,
    );
    for (const r of measured) {
      expect(r.cache_read_tokens! + (r.cache_write_tokens ?? 0)).toBeLessThanOrEqual(
        r.input_tokens!,
      );
    }
    // Sessions without a working directory belong to no project: the unassigned bucket ("").
    const named = p.projects.filter((x) => x.name !== "");
    const unassigned = p.projects.find((x) => x.name === "")!;
    expect(named).toHaveLength(7);
    expect(unassigned.sessions).toBe(2);
    expect(unassigned.sources).toEqual(["Gemini CLI"]);
    expect(unassigned.display_path).toBeNull();
    expect(rows.filter((r) => r.project === null)).toHaveLength(2);
    expect(p.projects.reduce((a, x) => a + x.sessions, 0)).toBe(p.total_sessions);
    expect(p.projects.reduce((a, x) => a + x.breakdown.total, 0)).toBe(b.total);
    for (const r of rows.filter((x) => x.usage_buckets)) {
      const sum = r.usage_buckets!.reduce((a, [, t]) => a + t, 0);
      expect(sum).toBe(r.input_tokens! + r.output_tokens!);
    }
    const parent = p.tree[0].children[0];
    expect(parent.children).toHaveLength(2);
    expect(parent.stats.own_tokens).toBe(parent.row!.input_tokens! + parent.row!.output_tokens!);
  });

  it("prices every cost and estimate with one price list", () => {
    // An estimate for every session with a model and input, output and cache-read tokens.
    expect(Object.keys(p.estimates).sort()).toEqual(
      rows
        .filter((r) => r.model !== null && r.input_tokens !== null)
        .map((r) => r.id)
        .sort(),
    );
    // A cost recorded for the session alone equals its estimate (same synthetic prices) ...
    const own = rows.filter((r) => r.cost_usd !== null && r.cost_scope === "own");
    expect(own).toHaveLength(5);
    for (const r of own) expect(r.cost_usd).toBe(p.estimates[r.id]);
    // ... and a tree-scoped client estimate covers the session and its subagents.
    const root = p.tree[0].children[0];
    const family = [root.row!, ...root.children.map((c) => c.row!)];
    expect(root.row!.cost_scope).toBe("tree");
    expect(root.row!.cost_usd).toBeCloseTo(
      family.reduce((a, r) => a + p.estimates[r.id], 0),
      6,
    );
    expect(family.slice(1).every((r) => r.cost_usd === null)).toBe(true);
    // Same model, same prices: the cost is linear in the four token counts.
    const [a, c] = rows.filter((r) => r.source === "Codex" && r.cache_write_tokens === 0);
    const perToken = (r: typeof a) => {
      const fresh = r.input_tokens! - r.cache_read_tokens!;
      const usd = (fresh * 1.25 + r.cache_read_tokens! * 0.125 + r.output_tokens! * 10) / 1e6;
      return Math.round(usd * 1e4) / 1e4;
    };
    expect(p.estimates[a.id]).toBe(perToken(a));
    expect(p.estimates[c.id]).toBe(perToken(c));
    expect(p.cost_summary.rows_with_cost).toBe(8);
  });

  it("lists all 13 adapters, ten of them detected, with the store behind every field", () => {
    expect(p.source_health).toHaveLength(13);
    expect(p.source_health.every((h) => h.adapter_id !== null)).toBe(true);
    const detected = p.source_health.filter((h) => h.detected);
    expect(detected).toHaveLength(10);
    expect(new Set(detected.map((h) => h.source))).toEqual(new Set(rows.map((r) => r.source)));
    expect(detected.reduce((a, h) => a + h.sessions, 0)).toBe(rows.length);
    const formats = (source: string) =>
      (p.source_health.find((h) => h.source === source)!.stores ?? []).map((s) =>
        s.status.kind === "recognized" ? s.status.format : s.status.kind,
      );
    // Codex thread names and branches come from the state database, archived rollouts from
    // their own folder; Antigravity token counts from the transcript logs.
    expect(formats("Codex")).toContain("Codex state_5.sqlite (threads table)");
    expect(formats("Codex").filter((f) => f === "Codex rollout JSONL files")).toHaveLength(3);
    expect(formats("Antigravity")).toContain("antigravity transcript logs");
    expect(p.warnings).toEqual([]);
    expect(p.environment_notes).toEqual([]);
    expect(p.custom_locations?.notice).toBeNull();
  });
});
