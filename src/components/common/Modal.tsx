import { useEffect, useId, useRef, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { X } from "lucide-react";
import { useI18n } from "../../i18n";

const modalStack: string[] = [];
interface ModalProps { title: string; children: ReactNode; onClose: () => void; footer?: ReactNode; wide?: boolean; busy?: boolean; className?: string }
export function Modal({ title, children, onClose, footer, wide, busy = false, className = "" }: ModalProps) {
  const { t } = useI18n();
  const id = useId();
  const root = useRef<HTMLDivElement>(null);
  const close = useRef(onClose);
  close.current = onClose;
  const busyRef = useRef(busy);
  busyRef.current = busy;
  useEffect(() => {
    const previous = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    modalStack.push(id);
    const timer = window.setTimeout(() => {
      const first = root.current?.querySelector<HTMLElement>("[autofocus], input:not([disabled]), textarea:not([disabled]), select:not([disabled]), button:not([disabled])");
      (first ?? root.current)?.focus();
    });
    function keydown(event: KeyboardEvent) {
      if (modalStack.at(-1) !== id) return;
      if (event.key === "Escape" && !busyRef.current) { event.preventDefault(); event.stopImmediatePropagation(); close.current(); }
      if (event.key !== "Tab") return;
      const elements = Array.from(root.current?.querySelectorAll<HTMLElement>("button:not([disabled]), input:not([disabled]), textarea:not([disabled]), select:not([disabled]), a[href], [tabindex='0']") ?? []).filter(el => el.getClientRects().length > 0);
      if (!elements.length) { event.preventDefault(); root.current?.focus(); return; }
      const first = elements[0], last = elements[elements.length - 1];
      if (event.shiftKey && (document.activeElement === first || !root.current?.contains(document.activeElement))) { event.preventDefault(); last.focus(); }
      else if (!event.shiftKey && (document.activeElement === last || !root.current?.contains(document.activeElement))) { event.preventDefault(); first.focus(); }
    }
    document.addEventListener("keydown", keydown, true);
    return () => { clearTimeout(timer); document.removeEventListener("keydown", keydown, true); const index = modalStack.indexOf(id); if (index >= 0) modalStack.splice(index, 1); previous?.focus(); };
  }, [id]);
  return createPortal(<div className="modal-backdrop" onMouseDown={e => { if (e.target === e.currentTarget && !busy) onClose(); }}>
    <div ref={root} role="dialog" aria-modal="true" aria-labelledby={id} tabIndex={-1} className={`modal ${wide ? "modal-wide" : ""} ${className}`}>
      <header className="modal-header"><h2 id={id}>{title}</h2><button className="icon-btn" disabled={busy} onClick={onClose} aria-label={t("common.close")}><X size={18}/></button></header>
      <div className="modal-body">{children}</div>
      {footer && <footer className="modal-footer">{footer}</footer>}
    </div>
  </div>, document.body);
}
