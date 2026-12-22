import { type ReactNode, useEffect, useLayoutEffect, useRef } from "react";

interface DrawerPanelProps {
  open: boolean;
  side: "left" | "right";
  widthPx: number;
  label: string;
  onClose: () => void;
  /** Optional fallback element to receive focus when the drawer closes (if trigger is gone). */
  fallbackFocusRef?: React.RefObject<HTMLElement | null>;
  children: ReactNode;
}

const FOCUSABLE_SELECTOR =
  'button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';

/**
 * Accessible temporary modal side panel.
 * Traps Tab focus inside the panel, moves focus in on open, closes on Escape or backdrop click,
 * and restores focus to the trigger or fallback element on close.
 */
export function DrawerPanel({
  open,
  side,
  widthPx,
  label,
  onClose,
  fallbackFocusRef,
  children,
}: DrawerPanelProps) {
  const panelRef = useRef<HTMLDivElement>(null);
  const restoreFocusRef = useRef<HTMLElement | null>(null);
  const wasOpenRef = useRef(false);

  useLayoutEffect(() => {
    if (open && !wasOpenRef.current) {
      wasOpenRef.current = true;
      // `body` (e.g. when a closing palette opened this drawer) is not a meaningful return target.
      const active = document.activeElement;
      restoreFocusRef.current =
        active instanceof HTMLElement && active !== document.body ? active : null;
      const firstFocusable = panelRef.current?.querySelector<HTMLElement>(FOCUSABLE_SELECTOR);
      if (firstFocusable) {
        firstFocusable.focus();
      } else {
        panelRef.current?.focus();
      }
    } else if (!open && wasOpenRef.current) {
      wasOpenRef.current = false;
      const target =
        restoreFocusRef.current && document.contains(restoreFocusRef.current)
          ? restoreFocusRef.current
          : fallbackFocusRef?.current ?? null;
      restoreFocusRef.current = null;
      target?.focus();
    }
  }, [open, fallbackFocusRef]);

  useEffect(() => {
    return () => {
      wasOpenRef.current = false;
      restoreFocusRef.current = null;
    };
  }, []);

  if (!open) return null;

  const handleKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      onClose();
      return;
    }
    if (e.key === "Tab" && panelRef.current) {
      const focusables = panelRef.current.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR);
      if (focusables.length === 0) {
        e.preventDefault();
        return;
      }
      const first = focusables[0];
      const last = focusables[focusables.length - 1];
      if (e.shiftKey && document.activeElement === first) {
        e.preventDefault();
        last.focus();
      } else if (!e.shiftKey && document.activeElement === last) {
        e.preventDefault();
        first.focus();
      }
    }
  };

  return (
    <div
      className="fixed inset-0 z-40 flex bg-black/55"
      onClick={onClose}
      data-testid={`drawer-backdrop-${side}`}
    >
      <div
        ref={panelRef}
        role="dialog"
        aria-modal="true"
        aria-label={label}
        tabIndex={-1}
        onKeyDown={handleKeyDown}
        onClick={(e) => e.stopPropagation()}
        style={{ width: `min(${widthPx}px, calc(100vw - 24px))` }}
        className={`flex h-full max-w-full flex-col bg-[var(--bg-panel)] shadow-2xl ${
          side === "right"
            ? "ml-auto border-l border-[var(--border-control)]"
            : "mr-auto border-r border-[var(--border-control)]"
        }`}
      >
        {children}
      </div>
    </div>
  );
}
