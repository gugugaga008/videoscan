import type { ReactNode } from "react";
import { AlertCircle, LoaderCircle, type LucideIcon } from "lucide-react";
import { useI18n } from "../../i18n";
import { statusMeta } from "../../types";

export function Spinner({ size = 16 }: { size?: number }) { return <LoaderCircle size={size} className="spin" aria-hidden="true"/>; }
export function Section({ title, description, actions, children, className = "" }: { title?: string; description?: string; actions?: ReactNode; children: ReactNode; className?: string }) {
  return <section className={`card ${className}`}>
    {(title || actions) && <div className="card-hd"><div><h2 className="card-title">{title}</h2>{description && <p className="card-sub">{description}</p>}</div>{actions && <div className="actions">{actions}</div>}</div>}
    {children}
  </section>;
}
export function Field({ label, hint, children, className = "" }: { label: string; hint?: string; children: ReactNode; className?: string }) {
  return <label className={`field ${className}`}><span className="field-label">{label}</span>{children}{hint && <span className="field-hint">{hint}</span>}</label>;
}
export function Toggle({ label, hint, checked, onChange, disabled }: { label: string; hint?: string; checked: boolean; onChange: (value: boolean) => void; disabled?: boolean }) {
  return <label className="toggle-row"><span><span className="toggle-label">{label}</span>{hint && <span className="field-hint">{hint}</span>}</span><input type="checkbox" role="switch" checked={checked} disabled={disabled} onChange={e => onChange(e.target.checked)}/><span className="toggle-track" aria-hidden="true"/></label>;
}
export function EmptyState({ icon: Icon, title, description, children, compact }: { icon: LucideIcon; title: string; description?: string; children?: ReactNode; compact?: boolean }) {
  return <div className={`empty-state ${compact ? "compact" : ""}`}><div className="empty-icon"><Icon size={compact ? 24 : 34} strokeWidth={1.4}/></div><h2>{title}</h2>{description && <p>{description}</p>}{children && <div className="actions">{children}</div>}</div>;
}
export function ErrorNotice({ error, onRetry }: { error: string | null; onRetry?: () => void }) {
  const { t } = useI18n();
  if (!error) return null;
  return <div className="error-notice" role="alert"><AlertCircle size={17}/><span>{error}</span>{onRetry && <button className="btn btn-sm" onClick={onRetry}>{t("common.retry")}</button>}</div>;
}
export function StatusBadge({ status }: { status: string }) {
  const { t } = useI18n();
  const { label, tone } = statusMeta(status);
  return <span className={`badge badge-${tone}`}>{t(label) === label ? status : t(label)}</span>;
}
export function ProgressBar({ value, label }: { value: number; label?: string }) {
  const percent = Math.min(100, Math.max(0, Number.isFinite(value) ? value : 0));
  return <div className="prog-track" role="progressbar" aria-label={label} aria-valuenow={percent} aria-valuemin={0} aria-valuemax={100}><div className="prog-bar" style={{ width: `${percent}%` }}/></div>;
}
export const errorText = (error: unknown): string => error instanceof Error ? error.message : String(error);
export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  const index = Math.min(4, Math.floor(Math.log(bytes) / Math.log(1024)));
  return `${(bytes / 1024 ** index).toLocaleString(undefined, { maximumFractionDigits: index < 2 ? 0 : 1 })} ${units[index]}`;
}
