import { Clapperboard, Search, Settings2, Sparkles, Tags, Zap } from "lucide-react";
import { useI18n } from "../../i18n";
import type { MainPage } from "../../types";

export function IconRail({ page, running, onNavigate,hasUpdate }: { page: MainPage; running: number; onNavigate: (page: MainPage) => void;hasUpdate?:boolean }) {
  const { t } = useI18n();
  const entries = [
    { page: "search", icon: Search }, { page: "library", icon: Clapperboard },
    { page: "tags", icon: Tags }, { page: "queue", icon: Zap },
    { page: "prompts", icon: Sparkles }, { page: "settings", icon: Settings2 },
  ] as const;
  return <nav className="icon-rail" aria-label={t("app.name")}>{entries.map(({ page: key, icon: Icon }) => <button key={key} className={`rail-item ${page === key ? "active" : ""} ${key === "settings" ? "rail-bottom" : ""}`} aria-current={page === key ? "page" : undefined} onClick={() => onNavigate(key)} title={t(`nav.${key}`)}>
    {key==="settings"&&hasUpdate&&<span className="update-dot"/>}{key === "queue" && running > 0 && <span className="rail-badge">{running}</span>}<Icon size={20} strokeWidth={1.8}/><span>{t(`nav.${key}`)}</span>
  </button>)}</nav>;
}
