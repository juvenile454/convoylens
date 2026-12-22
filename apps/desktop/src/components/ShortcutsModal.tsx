import { X } from "lucide-react";
import { useEffect, useMemo, useRef } from "react";
import { getShortcutGuide, isMacPlatform } from "../lib/actions";

export function ShortcutsModal({ open, onClose }: { open: boolean; onClose: () => void }) {
  const isMac = useMemo(() => isMacPlatform(), []);
  const shortcuts = useMemo(() => getShortcutGuide(isMac), [isMac]);
  const closeBtnRef = useRef<HTMLButtonElement>(null);
  const dialogRef = useRef<HTMLDivElement>(null);
  const restoreFocusRef = useRef<HTMLElement | null>(null);

  useEffect(() => {
    if (open) {
      restoreFocusRef.current =
        document.activeElement instanceof HTMLElement ? document.activeElement : null;
      const id = window.setTimeout(() => closeBtnRef.current?.focus(), 0);
      return () => window.clearTimeout(id);
    } else if (restoreFocusRef.current) {
      restoreFocusRef.current.focus();
      restoreFocusRef.current = null;
    }
  }, [open]);

  if (!open) return null;

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-4"
      onClick={onClose}
    >
      <div
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-labelledby="shortcuts-modal-title"
        onKeyDown={(e) => {
          if (e.key === "Escape") {
            e.stopPropagation();
            onClose();
          } else if (e.key === "Tab") {
            e.preventDefault();
            closeBtnRef.current?.focus();
          }
        }}
        className="max-h-[85vh] w-full max-w-lg overflow-y-auto rounded-[var(--radius-md)] border border-[var(--border-control)] bg-[var(--bg-panel)] p-4 shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="mb-3 flex items-center justify-between border-b border-[var(--border-subtle)] pb-2">
          <h2
            id="shortcuts-modal-title"
            className="text-[length:var(--font-heading)] font-semibold text-[var(--text-1)]"
          >
            Keyboard Shortcuts
          </h2>
          <button
            ref={closeBtnRef}
            type="button"
            onClick={onClose}
            aria-label="Close keyboard shortcuts"
            className="flex h-7 w-7 items-center justify-center rounded text-[var(--text-3)] hover:bg-[var(--bg-raised)] hover:text-[var(--text-1)]"
          >
            <X className="h-4 w-4" aria-hidden="true" />
          </button>
        </div>
        <div className="flex flex-col gap-2">
          {shortcuts.map((entry) => (
            <div key={entry.id} className="flex items-center justify-between gap-3 text-[length:var(--font-table)]">
              <div className="min-w-0">
                <div className="text-[var(--text-1)]">{entry.description}</div>
                {entry.scope && (
                  <div className="text-[length:var(--font-meta)] text-[var(--text-3)]">{entry.scope}</div>
                )}
              </div>
              <kbd className="font-mono-num shrink-0 rounded border border-[var(--border-control)] bg-[var(--bg-raised)] px-2 py-0.5 text-[length:var(--font-meta)] text-[var(--text-1)]">
                {entry.keys}
              </kbd>
            </div>
          ))}
        </div>
      </div>
    </div>
  );
}
