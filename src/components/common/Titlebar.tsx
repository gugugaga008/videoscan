import { useEffect, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { Settings2, CircleHelp, Maximize, Minimize, Minus, Moon, Search, Sun, Monitor, X } from "lucide-react";
import { api } from "../../api";
import { useI18n } from "../../i18n";
import { SchedulerPill } from "../queue/SchedulerPill";
import type { SchedulerStatus, AppearanceSettings } from "../../types";
import { VersionBadge } from "./VersionBadge";
import { BrandLogo } from "./BrandLogo";
import { errorText } from "./UI";

interface Props {
  scheduler?:SchedulerStatus|null;onSchedule?:()=>void;
  breadcrumb: string[]; running: number; queued: number; appearance: AppearanceSettings;
  onSearch: () => void; onQueue: () => void; onGuide: () => void; onUpdater?:()=>void;hasUpdate?:boolean;
  onAppearance: (next: Partial<AppearanceSettings>) => void; onNotify: (message: string) => void;
}
export function Titlebar({ scheduler,onSchedule, hasUpdate,onUpdater, breadcrumb, running, queued, appearance, onSearch, onQueue, onGuide, onAppearance, onNotify }: Props) {
  const { t, language } = useI18n();
  const [maximized, setMaximized] = useState(false);
  useEffect(() => {
    if (!api.isDesktop()) return;
    let disposed = false;
    let unlisten: (() => void) | undefined;
    const win = getCurrentWindow();
    const update = () => { void win.isMaximized().then(value => { if (!disposed) setMaximized(value); }).catch(() => {}); };
    update();
    void win.onResized(update).then(fn => { if (disposed) fn(); else unlisten = fn; }).catch(() => {});
    return () => { disposed = true; unlisten?.(); };
  }, []);
  const control = (kind: "minimize" | "maximize" | "close") => {
    if (!api.isDesktop()) return;
    const win = getCurrentWindow();
    void (kind === "minimize" ? win.minimize() : kind === "maximize" ? win.toggleMaximize() : win.close()).catch(e => onNotify(t("common.error", { error: errorText(e) })));
  };
  const theme = appearance.theme;
  const ThemeIcon = theme === "system" ? Monitor : theme === "light" ? Sun : Moon;
  return <header className="titlebar" data-tauri-drag-region onDoubleClick={e => { if (!(e.target as HTMLElement).closest("button, input")) control("maximize"); }}>
    <div className="titlebar-left" data-tauri-drag-region>
      <div className="brand-lockup" data-tauri-drag-region><BrandLogo/><span data-tauri-drag-region>{t("app.name")}</span><VersionBadge/></div>
      <div className="breadcrumb" data-tauri-drag-region>{breadcrumb.map((item, index) => <span key={`${index}-${item}`} data-tauri-drag-region>{index > 0 && <span className="breadcrumb-separator">/</span>}{index === breadcrumb.length - 1 ? <strong>{item}</strong> : item}</span>)}</div>
    </div>
    <div className="titlebar-center"><button className="spotlight-trigger" onClick={onSearch} title={t("title.searchHint")}><span className="spotlight-trigger-left"><Search size={14}/><span>{t("title.search")}</span></span><kbd className="kbd">Ctrl + K</kbd></button></div>
    <div className="titlebar-right">
      {onSchedule&&<SchedulerPill status={scheduler??null} onClick={onSchedule}/>}
      {running > 0 && <button className="live-pill" onClick={onQueue}><span className="pulse-dot"/>{queued > 0 ? t("title.runningQueued", { running, pending: running + queued }) : t("title.running", { count: running })}</button>}
      <button className="btn btn-sm quick-language" onClick={() => onAppearance({ language: language === "zh-CN" ? "en-US" : "zh-CN" })}>{t("title.language")}</button>
      <button className="btn btn-sm quick-theme" onClick={() => onAppearance({ theme: theme === "dark" ? "light" : theme === "light" ? "system" : "dark" })} title={t(`theme.${theme}`)}><ThemeIcon size={13}/><span>{t(`theme.${theme}Short`)}</span></button>
      <button className="btn btn-sm btn-soft quick-guide" onClick={onGuide}><CircleHelp size={13}/><span>{t("title.guide")}</span></button>
      {onUpdater&&<button className="btn btn-sm quick-update" onClick={onUpdater} title={t("title.updater")} aria-label={t("title.updater")}><Settings2 size={14}/>{hasUpdate&&<span className="update-dot"/>}</button>}
      <div className="win-controls"><button className="win-btn" onClick={() => control("minimize")} aria-label={t("title.minimize")}><Minus size={14}/></button><button className="win-btn" onClick={() => control("maximize")} aria-label={t("title.maximize")}>{maximized ? <Minimize size={13}/> : <Maximize size={13}/>}</button><button className="win-btn close" onClick={() => control("close")} aria-label={t("title.close")}><X size={16}/></button></div>
    </div>
  </header>;
}
