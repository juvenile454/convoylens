import type { Status } from "../lib/types";

interface StatusGlyphProps {
  status: Status;
  live?: boolean | null;
  bundle?: boolean;
  size?: number;
}

/**
 * Geometric status icon (color never carries meaning alone — shape differs for every state).
 * Mint (--state-running) is reserved strictly for running (`active`) and open (`live`).
 * Unknown stroke uses --text-3 (#8e9db2) so graphical contrast stays >= 4.5:1 on all panels.
 */
export function StatusGlyph({ status, live, bundle, size = 12 }: StatusGlyphProps) {
  const style = { width: `${size / 16}rem`, height: `${size / 16}rem` };

  if (bundle) {
    return (
      <svg
        width={size}
        height={size}
        style={style}
        viewBox="0 0 12 12"
        className="shrink-0"
        aria-label="Cron bundle"
      >
        <path
          d="M2.5 1.5h7M2.5 10.5h7M3.5 1.5v2L6 6 8.5 3.5v-2M3.5 10.5v-2L6 6l2.5 2.5v2"
          fill="none"
          stroke="var(--text-3)"
          strokeWidth="1.2"
          strokeLinecap="round"
          strokeLinejoin="round"
        />
      </svg>
    );
  }

  if (status === "active") {
    return (
      <svg
        width={size}
        height={size}
        style={style}
        viewBox="0 0 12 12"
        className="shrink-0"
        aria-label="Running"
      >
        <circle cx="6" cy="6" r="4.2" fill="var(--state-running)" />
      </svg>
    );
  }

  if (live) {
    return (
      <svg
        width={size}
        height={size}
        style={style}
        viewBox="0 0 12 12"
        className="shrink-0"
        aria-label="Open"
      >
        <circle cx="6" cy="6" r="4.2" fill="none" stroke="var(--state-running)" strokeWidth="1.4" />
        <circle cx="6" cy="6" r="1.7" fill="var(--state-running)" />
      </svg>
    );
  }

  if (status === "recent") {
    return (
      <svg
        width={size}
        height={size}
        style={style}
        viewBox="0 0 12 12"
        className="shrink-0"
        aria-label="Recent"
      >
        <circle cx="6" cy="6" r="4.2" fill="none" stroke="var(--text-2)" strokeWidth="1.3" />
        <path d="M6 1.8A4.2 4.2 0 0 0 6 10.2Z" fill="var(--text-2)" />
      </svg>
    );
  }

  if (status === "idle") {
    return (
      <svg
        width={size}
        height={size}
        style={style}
        viewBox="0 0 12 12"
        className="shrink-0"
        aria-label="Idle"
      >
        <circle cx="6" cy="6" r="4.2" fill="none" stroke="var(--text-3)" strokeWidth="1.3" />
      </svg>
    );
  }

  if (status === "ended") {
    return (
      <svg
        width={size}
        height={size}
        style={style}
        viewBox="0 0 12 12"
        className="shrink-0"
        aria-label="Ended"
      >
        <path
          d="M2.6 6.4 5 8.8 9.6 3.5"
          fill="none"
          stroke="var(--text-3)"
          strokeWidth="1.4"
          strokeLinecap="round"
          strokeLinejoin="round"
        />
      </svg>
    );
  }

  return (
    <svg
      width={size}
      height={size}
      style={style}
      viewBox="0 0 12 12"
      className="shrink-0"
      aria-label="Unknown"
    >
      <circle
        cx="6"
        cy="6"
        r="4.2"
        fill="none"
        stroke="var(--text-3)"
        strokeWidth="1.2"
        strokeDasharray="2 1.5"
      />
    </svg>
  );
}
