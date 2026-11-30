import { Clapperboard, Search, Settings2, Sparkles, Tags, Zap } from "lucide-react";
import { useI18n } from "../../i18n";
import type { MainPage } from "../../types";

export function IconRail({ page, running, queued, onNavigate, hasUpdate }: { page: MainPage; running: number; queued: number; onNavigate: (page: MainPage) => void; hasUpdate?: boolean }) {
  const { t } = useI18n();
  const pending = running + queued;
  const entries = [
    { page: "search", icon: Search }, { page: "library", icon: Clapperboard },
    { page: "tags", icon: Tags }, { page: "queue", icon: Zap },
    { page: "prompts", icon: Sparkles }, { page: "settings", icon: Settings2 },
  ] as const;
  return <nav className="icon-rail" aria-label={t("app.name")}>{entries.map(({ page: key, icon: Icon }) => <button key={key} className={`rail-item ${page === key ? "active" : ""} ${key === "settings" ? "rail-bottom" : ""}`} aria-current={page === key ? "page" : undefined} onClick={() => onNavigate(key)} title={key === "queue" && pending > 0 ? t("queue.badgeTitle", { running, queued, pending }) : t(`nav.${key}`)}>
    {key==="settings"&&hasUpdate&&<span className="update-dot"/>}{key === "queue" && pending > 0 && <span className="rail-badge">{pending > 99 ? "99+" : pending}</span>}<Icon size={20} strokeWidth={1.8}/><span>{t(`nav.${key}`)}</span>
  </button>)}</nav>;
}
