import { useEffect, useState } from "react";
import { ArrowLeft, ArrowRight, Check, FolderOpen, HardDrive, Plug, ShieldCheck } from "lucide-react";
import { api } from "../../api";
import { useI18n } from "../../i18n";
import { PROVIDER_PRESETS, type AppSettings, type FfmpegInstallProgress, type ProviderConfig, type ToolStatus } from "../../types";
import { providerFromTemplate } from "../settings/ProvidersSettings";
import { InstallProgress, ToolCards } from "../settings/DepsSettings";
import { BrandLogo } from "./BrandLogo";
import { Modal } from "./Modal";
import { ErrorNotice, Field, Spinner, errorText } from "./UI";

export function OnboardingModal({ settings, tools, providers, progress, installing, onInstall, onSave, onRefresh, onClose, onNotify }: { settings: AppSettings; tools: ToolStatus | null; providers: ProviderConfig[]; progress: FfmpegInstallProgress | null; installing: boolean; onInstall: (url: string) => Promise<void>; onSave: (settings: AppSettings) => Promise<void>; onRefresh: () => Promise<void>; onClose: () => void; onNotify: (message: string) => void }) {
  const { t } = useI18n();
  const [step, setStep] = useState(0);
  const [template, setTemplate] = useState("dashscope");
  const [key, setKey] = useState("");
  const [providerReady, setProviderReady] = useState(providers.some(provider => provider.enabled && (provider.apiKey || /localhost|127\.0\.0\.1/.test(provider.baseUrl))));
  const [directory, setDirectory] = useState(settings.storage.dataDir || tools?.dataDir || settings.workspaceDir);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [testMessage, setTestMessage] = useState("");
  const [detected, setDetected] = useState(tools);
  useEffect(() => { let disposed = false; void api.getToolStatus().then(value => { if (!disposed) setDetected(value); }).catch(e => { if (!disposed) setError(errorText(e)); }); return () => { disposed = true; }; }, []);
  useEffect(() => { if (tools) setDetected(tools); }, [tools]);
  const close = async (complete: boolean) => {
    setBusy(true); setError(null);
    try {
      if (complete && directory.trim() && directory.trim() !== settings.storage.dataDir) await api.changeDataDir(directory.trim(), true);
      const current = await api.getSettings();
      await onSave({ ...current, appearance: { ...current.appearance, onboardingCompleted: true } });
      if (complete) { await onRefresh(); onNotify(t("onboarding.ready")); } onClose();
    } catch (e) { setError(errorText(e)); } finally { setBusy(false); }
  };
  const connect = async () => {
    if (template !== "ollama" && !key.trim()) { setError(t("onboarding.missingKey")); return; }
    setBusy(true); setError(null); setTestMessage("");
    try {
      const provider = { ...providerFromTemplate(template), apiKey: key.trim() };
      const result = await api.testProviderConnection(provider, provider.models[0]);
      if (!result.ok) throw new Error(result.message);
      provider.lastLatencyMs = result.latencyMs;
      await api.upsertProvider(provider);
      const current = await api.getSettings();
      const route = { providerId: provider.id, model: provider.models[0], imageDetail: "high", temperature: .3, maxTokens: 4096 };
      const modelRouting = { overview: route, detail: { ...route }, merge: { ...route, imageDetail: "text" }, ask: { ...route, imageDetail: "auto" }, useLlmMerge: current.modelRouting.useLlmMerge };
      await onSave({ ...current, modelRouting });
      setProviderReady(true); setTestMessage(t("provider.testSuccess", { latency: result.latencyMs, message: result.message })); await onRefresh();
    } catch (e) { setError(errorText(e)); } finally { setBusy(false); }
  };
  const install = async () => {
    setError(null);
    try { const mirrors = await api.getFfmpegMirrors(); const mirror = mirrors.find(source => source.id === "gh-proxy-btbn") ?? mirrors[0]; if (!mirror) throw new Error(t("deps.noMirrors")); await onInstall(mirror.url); setDetected(await api.getToolStatus()); } catch (e) { setError(errorText(e)); }
  };
  const steps = ["environment", "provider", "storage"] as const;
  return <Modal wide title={t("onboarding.title")} onClose={() => { void close(false); }} busy={busy || installing} className="onboarding-modal" footer={<><button className="text-btn" disabled={busy || installing} onClick={() => void close(false)}>{t("onboarding.skip")}</button><div className="toolbar-spacer"/>{step > 0 && <button className="btn" disabled={busy || installing} onClick={() => setStep(value => value - 1)}><ArrowLeft size={14}/>{t("common.back")}</button>}{step < 2 ? <button className="btn btn-primary" disabled={busy || installing || (step === 1 && !providerReady)} onClick={() => { setError(null); setStep(value => value + 1); }}>{t("common.next")}<ArrowRight size={14}/></button> : <button className="btn btn-primary" disabled={busy || installing || !directory.trim()} onClick={() => void close(true)}>{busy ? <Spinner/> : <Check size={14}/>} {t("onboarding.complete")}</button>}</>}>
    <div className="onboarding-brand"><BrandLogo size={56}/><div><h2>{t("app.tagline")}</h2><p>{t("onboarding.subtitle")}</p></div></div>
    <div className="onboarding-steps">{steps.map((name, index) => <div className={`${step === index ? "current" : ""} ${step > index ? "done" : ""}`} key={name}><span>{step > index ? <Check size={14}/> : index + 1}</span><strong>{t(`onboarding.${name}`)}</strong></div>)}</div><ErrorNotice error={error}/>
    {step === 0 && <div className="onboarding-step"><p>{t("onboarding.environmentHint")}</p><ToolCards tools={detected}/><InstallProgress progress={progress}/>{(!detected?.ffmpegFound || !detected?.ffprobeFound) && <button className="btn btn-primary" disabled={installing} onClick={() => void install()}>{installing ? <Spinner/> : <ShieldCheck size={15}/>} {t("onboarding.install")}</button>}</div>}
    {step === 1 && <div className="onboarding-step"><p>{t("onboarding.providerHint")}</p><Field label={t("routing.provider")}><select value={template} onChange={event => { setTemplate(event.target.value); setKey(""); setTestMessage(""); }}>{PROVIDER_PRESETS.filter(preset => ["dashscope", "openrouter", "ollama"].includes(preset.id)).map(preset => <option value={preset.id} key={preset.id}>{preset.name}</option>)}</select></Field><Field label={t("provider.key")} hint={t(PROVIDER_PRESETS.find(preset => preset.id === template)?.hint ?? "provider.keyHint")}><input type="password" autoComplete="off" value={key} placeholder={t("provider.keyHint")} onChange={event => setKey(event.target.value)} disabled={busy}/></Field>{testMessage && <p className="success-text" role="status">{testMessage}</p>}<div className="row-between"><span className="small text-muted">{providerReady ? t("onboarding.providerSaved") : t("onboarding.needProvider")}</span><button className="btn btn-soft" disabled={busy} onClick={() => void connect()}>{busy ? <Spinner/> : <Plug size={14}/>} {t("onboarding.test")}</button></div></div>}
    {step === 2 && <div className="onboarding-step"><div className="onboarding-storage-icon"><HardDrive size={34}/></div><p>{t("onboarding.storageHint")}</p><Field label={t("storage.root")}><div className="input-with-button"><input className="mono" value={directory} onChange={event => setDirectory(event.target.value)} disabled={busy}/><button className="btn" disabled={busy} onClick={() => { void api.pickFolder(t("storage.choose")).then(path => { if (path) setDirectory(path); }).catch(e => setError(errorText(e))); }}><FolderOpen size={14}/>{t("deps.browse")}</button></div></Field><p className="small text-dim">{t("storage.migrationHint")}</p></div>}
  </Modal>;
}
