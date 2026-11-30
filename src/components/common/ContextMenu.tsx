import { useEffect, useRef, type ReactNode } from "react";
import { createPortal } from "react-dom";

export interface MenuItem { label: string; icon?: ReactNode; danger?: boolean; disabled?: boolean; onClick: () => void }
export function ContextMenu({ x, y, items, onClose }: { x: number; y: number; items: MenuItem[]; onClose: () => void }) {
  const ref = useRef<HTMLDivElement>(null);
  const close = useRef(onClose); close.current = onClose;
  useEffect(() => {
    const el = ref.current;
    if (el) { const rect = el.getBoundingClientRect(); el.style.left = `${Math.max(8, Math.min(x, window.innerWidth - rect.width - 8))}px`; el.style.top = `${Math.max(8, Math.min(y, window.innerHeight - rect.height - 8))}px`; el.querySelector<HTMLButtonElement>("button:not(:disabled)")?.focus(); }
    const outside = (event: MouseEvent) => { if (!ref.current?.contains(event.target as Node)) close.current(); };
    const key = (event: KeyboardEvent) => {
      if (event.key === "Escape") { event.preventDefault(); close.current(); }
      if (!["ArrowUp", "ArrowDown", "Home", "End"].includes(event.key)) return;
      event.preventDefault();
      const buttons = Array.from(ref.current?.querySelectorAll<HTMLButtonElement>("button:not(:disabled)") ?? []);
      const current = buttons.indexOf(document.activeElement as HTMLButtonElement);
      const next = event.key === "Home" ? 0 : event.key === "End" ? buttons.length - 1 : (current + (event.key === "ArrowUp" ? -1 : 1) + buttons.length) % buttons.length;
      buttons[next]?.focus();
    };
    document.addEventListener("mousedown", outside);
    document.addEventListener("keydown", key);
    window.addEventListener("resize", onClose);
    return () => { document.removeEventListener("mousedown", outside); document.removeEventListener("keydown", key); window.removeEventListener("resize", onClose); };
  }, [x, y, onClose]);
  return createPortal(<div ref={ref} role="menu" className="context-menu" style={{ left: x, top: y }}>{items.map((item, index) => <button key={index} role="menuitem" className={item.danger ? "danger-text" : ""} disabled={item.disabled} onClick={() => { onClose(); item.onClick(); }}>{item.icon}{item.label}</button>)}</div>, document.body);
}
