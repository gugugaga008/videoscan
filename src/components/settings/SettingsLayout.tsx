import { useEffect, useRef, useState } from "react";
import { Activity, DownloadCloud, BrainCircuit, Cpu, Database, Film, Package, Palette, Plug, Save } from "lucide-react";
import { useI18n } from "../../i18n";
import type { UpdateCheckResult, AppearanceSettings, AppSettings, FfmpegInstallProgress, ProjectSummary, ProviderConfig, ToolStatus } from "../../types";
import { ErrorNotice, Spinner, errorText } from "../common/UI";
import { ConcurrencySettings } from "./ConcurrencySettings";
import { DepsSettings } from "./DepsSettings";
import { GeneralSettings } from "./GeneralSettings";
import { PickerSettings } from "./PickerSettings";
import { ProvidersSettings } from "./ProvidersSettings";
import { RoutingSettings } from "./RoutingSettings";
import { StorageSettings } from "./StorageSettings";
import { DiagnosticsSettings } from "./DiagnosticsSettings";
import { UpdaterSettings } from "./UpdaterSettings";
import { ErrorBoundary } from "../common/ErrorBoundary";
import "../../styles/m8.css";

type SettingsTab = "general" | "providers" | "routing" | "picker" | "concurrency" | "deps" | "storage" | "diagnostics" | "updater";
export interface SettingsProps {
  navigationTarget?:string; onNavigate?:(target:string)=>void; hasUpdate?:boolean; onUpdateChecked?:(result:UpdateCheckResult)=>void;
  settings: AppSettings; providers: ProviderConfig[]; projects: ProjectSummary[]; tools: ToolStatus | null;
  installProgress: FfmpegInstallProgress | null; installing: boolean;
  onSave: (settings: AppSettings) => Promise<void>; onAppearance: (appearance: Partial<AppearanceSettings>) => void;
  onRefreshProviders: () => Promise<void>; onRefreshTools: () => Promise<void>; onDataChanged: () => Promise<void>;
  onInstall: (url: string) => Promise<void>; onNotify: (message: string) => void;
}
export function SettingsLayout({ navigationTarget, onNavigate, hasUpdate, onUpdateChecked, settings, providers, projects, tools, installProgress, installing, onSave, onAppearance, onRefreshProviders, onRefreshTools, onDataChanged, onInstall, onNotify }: SettingsProps) {
  const { t } = useI18n();
  const [tab, setTab] = useState<SettingsTab>("general");
  useEffect(()=>{const target=(navigationTarget??"").replace(/^#?settings:/,"").split("?")[0];if(["general","providers","routing","picker","concurrency","deps","storage","diagnostics","updater"].includes(target))setTab(target as SettingsTab);},[navigationTarget]);
  const [draft, setDraft] = useState(settings);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const source = useRef(settings);
  useEffect(() => {
    if (source.current === settings) return;
    // Appearance is saved immediately. Preserve unsaved engine edits across those saves.
    setDraft(previous => {
      if (JSON.stringify({ ...source.current, appearance: settings.appearance }) === JSON.stringify(settings)) return { ...previous, appearance: settings.appearance };
      return settings;
    });
    source.current = settings;
  }, [settings]);
  const dirty = JSON.stringify({ ...draft, appearance: settings.appearance }) !== JSON.stringify(settings);
  const tabs = [
    { id: "general", icon: Palette }, { id: "providers", icon: Plug }, { id: "routing", icon: BrainCircuit },
    { id: "picker", icon: Film }, { id: "concurrency", icon: Cpu }, { id: "deps", icon: Package }, { id: "storage", icon: Database },
    {id:"diagnostics",icon:Activity},{id:"updater",icon:DownloadCloud},
  ] as const;
  const save = async () => {
    setSaving(true); setError(null);
    try {
      const p = draft.picker, d = draft.detailExtraction;
      if (p.minLuma > p.maxLuma || d.minFramesPerSegment > d.maxFramesPerSegment || p.sampleFps <= 0 || p.sheetCols < 1 || p.sheetCols > 5 || p.sheetRows < 1 || p.sheetRows > 6 || d.targetFps <= 0 || (p.sheetQuality !== null && (p.sheetQuality < 10 || p.sheetQuality > 100))) throw new Error(t("picker.invalid"));
      await onSave({ ...draft, appearance: settings.appearance, prompts: { ...draft.prompts, useLlmMerge: draft.modelRouting.useLlmMerge } }); onNotify(t("settings.saved"));
      if (tab === "deps") await onRefreshTools();
    } catch (e) { setError(errorText(e)); } finally { setSaving(false); }
  };
  return <section className="main-view settings-shell"><aside className="settings-nav"><div className="sub-section-title">{t("settings.title")}</div>{tabs.map(({ id, icon: Icon }) => <button className={`snav-item ${tab === id ? "active" : ""}`} key={id} onClick={() => { setTab(id); setError(null); }}><Icon size={17}/><span>{t(`settings.${id}`)}</span>{id==="updater"&&hasUpdate&&<span className="update-dot"/>}{dirty && ["routing", "picker", "concurrency", "deps", "storage"].includes(id) && <span className="unsaved-dot"/>}</button>)}<div className="settings-nav-footer">{t("common.localFirst")}</div></aside>
    <div className="settings-main"><header className="page-topbar"><div><h1>{t(`settings.${tab}`)}</h1>{dirty && <p className="warning-text">{t("common.unsaved")}</p>}</div>{!["general", "providers", "diagnostics"].includes(tab) && <div className="actions"><button className="btn btn-sm" disabled={!dirty || saving} onClick={() => { setDraft(settings); setError(null); }}>{t("common.reset")}</button><button className="btn btn-primary btn-sm" disabled={!dirty || saving} onClick={() => void save()}>{saving ? <Spinner size={13}/> : <Save size={13}/>} {t("settings.save")}</button></div>}</header>
      <div className="scroll-pane settings-content"><ErrorNotice error={error}/><ErrorBoundary stage={`settings:${tab}`} resetKey={tab} onNavigate={onNavigate??(()=>{})}>
        {tab === "general" && <GeneralSettings value={settings.appearance} onChange={onAppearance}/>}
        {tab === "providers" && <ProvidersSettings providers={providers} onRefresh={onRefreshProviders} onNotify={onNotify}/>}
        {tab === "routing" && <RoutingSettings value={draft.modelRouting} providers={providers} onChange={modelRouting => setDraft(previous => ({ ...previous, modelRouting }))} onManage={() => setTab("providers")}/>}
        {tab === "picker" && <PickerSettings settings={draft} providers={providers} onChange={setDraft}/>}
        {tab === "concurrency" && <ConcurrencySettings settings={draft} onChange={setDraft}/>}
        {tab === "deps" && <DepsSettings settings={draft} tools={tools} progress={installProgress} installing={installing} onChange={setDraft} onInstall={onInstall} onRefreshTools={onRefreshTools} onNotify={onNotify}/>}
        {tab === "storage" && <StorageSettings settings={draft} projects={projects} onChange={setDraft} onSaveSettings={onSave} onChanged={onDataChanged} onNotify={onNotify}/>}
        {tab === "diagnostics" && <DiagnosticsSettings navigationTarget={navigationTarget} onNavigate={onNavigate??(()=>{})} onNotify={onNotify}/>}
        {tab === "updater" && <UpdaterSettings pendingSave={JSON.stringify(settings.updater)!==JSON.stringify(draft.updater)} settings={draft} onChange={setDraft} onNotify={onNotify} onChecked={onUpdateChecked}/>}
      </ErrorBoundary></div></div></section>;
}
