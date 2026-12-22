import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import App from "../App";

describe("ConvoyLens desktop UI", () => {
  it("marks every preview scenario as synthetic; only the showcase drops the banner", () => {
    const { unmount } = render(<App />);
    expect(screen.getByText("Synthetic Preview Mode")).toBeInTheDocument();
    expect(screen.getByText("SYNTHETIC PREVIEW")).toBeInTheDocument();
    unmount();

    window.history.replaceState({}, "", "/?preview=showcase");
    try {
      render(<App />);
      expect(screen.queryByText("Synthetic Preview Mode")).not.toBeInTheDocument();
      expect(screen.getByText("SYNTHETIC PREVIEW")).toBeInTheDocument();
    } finally {
      window.history.replaceState({}, "", "/");
    }
  });

  it("renders Sessions view with synthetic preview badge, global running counter, and primary + secondary KPIs", () => {
    render(<App />);
    expect(screen.getByText("ConvoyLens")).toBeInTheDocument();
    expect(screen.getByText("SYNTHETIC PREVIEW")).toBeInTheDocument();
    expect(screen.getByText("Matches")).toBeInTheDocument();
    expect(screen.getAllByText("Total Tokens").length).toBeGreaterThanOrEqual(1);
    expect(screen.getAllByText("Recorded Cost").length).toBeGreaterThanOrEqual(1);
    expect(screen.getByText(/rows contribute/i)).toBeInTheDocument();
    expect(screen.getByText(/Fresh Input/i)).toBeInTheDocument();
    expect(screen.getByText("View Summary")).toBeInTheDocument();
  });

  it("switches cleanly between Sessions, Projects, Analytics, and Sources views", () => {
    render(<App />);

    fireEvent.click(screen.getByRole("button", { name: "Projects" }));
    expect(screen.getByText("Tracked Projects")).toBeInTheDocument();
    expect(screen.getAllByText("convoylens").length).toBeGreaterThanOrEqual(1);
    // Filter sidebar stays available in Projects view
    expect(screen.getByText("All sources")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Analytics" }));
    expect(screen.getByText("Daily Token Consumption")).toBeInTheDocument();
    expect(screen.getByText("Fixed · 14 days")).toBeInTheDocument();
    expect(screen.getByText("Activity Heatmap")).toBeInTheDocument();
    expect(screen.getByText("Fixed · 28 days · Local time")).toBeInTheDocument();
    // Filter sidebar stays available in Analytics view too
    expect(screen.getByText("All sources")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Sources" }));
    expect(screen.getByText("Sources & Adapter Diagnostics")).toBeInTheDocument();
    expect(screen.getByText("OpenRouter Price Catalog")).toBeInTheDocument();
    expect(screen.getByText(/Strict Read-Only & Privacy Mode/)).toBeInTheDocument();
  });

  it("supports full filtering and removable filter chips inside Projects and Analytics", () => {
    render(<App />);

    // Filter inside Projects via Sidebar
    fireEvent.click(screen.getByRole("button", { name: "Projects" }));
    fireEvent.click(screen.getByRole("button", { name: /^Claude Code\s+\d+$/ }));
    expect(screen.getByText("Source: Claude Code")).toBeInTheDocument();

    // Clear filters clears the chip while staying in Projects and keeping period intact
    fireEvent.click(screen.getByRole("button", { name: "Clear filters" }));
    expect(screen.queryByText("Source: Claude Code")).not.toBeInTheDocument();
    expect(screen.getByText("Tracked Projects")).toBeInTheDocument();

    // Switch to Analytics and toggle a filter in-place via leaderboard / legend
    fireEvent.click(screen.getByRole("button", { name: "Analytics" }));
    fireEvent.click(screen.getByRole("button", { name: /^Codex\s+\d+$/ }));
    expect(screen.getByText("Source: Codex")).toBeInTheDocument();
    expect(screen.getByText("Activity Heatmap")).toBeInTheDocument();

    // Clicking the chip clear button removes the filter in-place
    fireEvent.click(screen.getByRole("button", { name: "Remove Source: Codex" }));
    expect(screen.queryByText("Source: Codex")).not.toBeInTheDocument();
  });

  it("toggles auto-refresh between Auto-refresh on and Auto-refresh paused", () => {
    render(<App />);

    const autoBtn = screen.getByRole("button", { name: "Auto-refresh on" });
    expect(autoBtn).toHaveAttribute("aria-pressed", "true");

    fireEvent.click(autoBtn);
    const pausedBtn = screen.getByRole("button", { name: "Auto-refresh paused" });
    expect(pausedBtn).toHaveAttribute("aria-pressed", "false");
    expect(screen.getByText(/· Paused/)).toBeInTheDocument();

    fireEvent.click(pausedBtn);
    expect(screen.getByRole("button", { name: "Auto-refresh on" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
  });

  it("opens Command Palette on Ctrl+K and Shortcuts modal on F1", () => {
    render(<App />);

    fireEvent.keyDown(window, { key: "k", ctrlKey: true });
    expect(screen.getByPlaceholderText("Type a command, source, or active project facet…")).toBeInTheDocument();
    fireEvent.keyDown(window, { key: "Escape" });

    fireEvent.keyDown(window, { key: "F1" });
    expect(screen.getByText("Keyboard Shortcuts")).toBeInTheDocument();
  });

  it("supports shared PeriodSelector with explicit Apply/Escape custom hours and no side effects on focus/typing", () => {
    render(<App />);

    // Open shared PeriodSelector in toolbar and pick Last hour
    fireEvent.click(screen.getByRole("button", { name: /^Period:/ }));
    fireEvent.click(screen.getByRole("radio", { name: /Last hour/ }));
    expect(screen.getByRole("button", { name: "Period: Last hour" })).toBeInTheDocument();

    // Open Custom… editor: focus, typing, and Escape must NOT change the active period
    fireEvent.click(screen.getByRole("button", { name: "Period: Last hour" }));
    fireEvent.click(screen.getByRole("button", { name: /Custom…/ }));
    const hoursInput = screen.getByLabelText("Custom period hours") as HTMLInputElement;
    fireEvent.focus(hoursInput);
    fireEvent.change(hoursInput, { target: { value: "12" } });
    fireEvent.blur(hoursInput);
    expect(screen.getByRole("button", { name: "Period: Last hour" })).toBeInTheDocument();
    fireEvent.keyDown(hoursInput, { key: "Escape" });
    expect(screen.getByRole("button", { name: "Period: Last hour" })).toBeInTheDocument();

    // Invalid input shows error and does NOT commit
    fireEvent.click(screen.getByRole("button", { name: "Period: Last hour" }));
    fireEvent.click(screen.getByRole("button", { name: /Custom…/ }));
    const hoursInput2 = screen.getByLabelText("Custom period hours") as HTMLInputElement;
    fireEvent.change(hoursInput2, { target: { value: "9999" } });
    fireEvent.click(screen.getByRole("button", { name: "Apply" }));
    expect(screen.getByRole("alert")).toHaveTextContent(/1 and 8760/);
    expect(screen.getByRole("button", { name: "Period: Last hour" })).toBeInTheDocument();

    // Valid integer 12 committed explicitly via Apply
    fireEvent.change(hoursInput2, { target: { value: "12" } });
    fireEvent.click(screen.getByRole("button", { name: "Apply" }));
    expect(screen.getByRole("button", { name: "Period: Last 12 hours" })).toBeInTheDocument();
  });
});
