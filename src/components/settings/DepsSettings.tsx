import { useEffect, useState } from "react";
import { CheckCircle2, Download, FolderOpen, Gauge, Package, RefreshCw } from "lucide-react";
import { api } from "../../api";
import { useI18n } from "../../i18n";
import type { AppSettings, FfmpegInstallProgress, FfmpegMirror, MirrorProbeResult, ToolStatus } from "../../types";
import { ErrorNotice, Field, ProgressBar, Section, Spinner, errorText, formatBytes } from "../common/UI";

export function InstallProgress({ progress }: { progress: FfmpegInstallProgress | null }) {
  const { t } = useI18n();
  if (!progress) return null;
  return <div className={`install-progress ${progress.stage === "error" ? "error" : ""}`} role="status"><div className="row-between"><strong>{t(`deps.${progress.stage}`)}</strong><span className="mono">{Math.round(progress.percent)}%</span></div><ProgressBar value={progress.percent}/><div className="row-between small text-muted"><span>{formatBytes(progress.downloadedBytes)}{progress.totalBytes > 0 ? ` / ${formatBytes(progress.totalBytes)}` : ` · ${t("deps.unknownSize")}`}</span><span className="mono">{t("deps.speed", { speed: formatBytes(progress.speedBps) })}</span></div>{progress.stage === "error" && <p className="danger-text">{progress.message}</p>}</div>;
}
export function ToolCards({ tools }: { tools: ToolStatus | null }) {
  const { t } = useI18n();
  return <div className="tool-status-grid">{([{ name: "FFmpeg", found: tools?.ffmpegFound, version: tools?.ffmpegVersion, path: tools?.ffmpegPath }, { name: "FFprobe", found: tools?.ffprobeFound, version: tools?.ffprobeVersion, path: tools?.ffprobePath }]).map(tool => <div className={`tool-status ${tool.found ? "ready" : "missing"}`} key={tool.name}><div><CheckCircle2 size={19}/><strong>{tool.name}</strong><span className={`badge badge-${tool.found ? "success" : "warn"}`}>{t(tool.found ? "deps.ready" : "deps.missing")}</span></div><p className="mono">{tool.version || t("common.pending")}</p><small className="mono" title={tool.path || ""}>{tool.path || t("deps.priority")}</small></div>)}</div>;
}
export function DepsSettings({ settings, tools, progress, installing, onChange, onInstall, onRefreshTools, onNotify }: { settings: AppSettings; tools: ToolStatus | null; progress: FfmpegInstallProgress | null; installing: boolean; onChange: (settings: AppSettings) => void; onInstall: (url: string) => Promise<void>; onRefreshTools: () => Promise<void>; onNotify: (message: string) => void }) {
  const { t } = useI18n();
  const [mirrors, setMirrors] = useState<FfmpegMirror[]>(settings.ffmpegMirrors);
  const [selected, setSelected] = useState(settings.ffmpegMirrors[0]?.id ?? "gh-proxy-btbn");
  const [custom, setCustom] = useState("");
  const [probes, setProbes] = useState<MirrorProbeResult[]>([]);
  const [probing, setProbing] = useState(false);
  const [detecting, setDetecting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => { let cancelled = false; void api.getFfmpegMirrors().then(value => { if (!cancelled) setMirrors(value); }).catch(e => { if (!cancelled) setError(errorText(e)); }); return () => { cancelled = true; }; }, []);
  const selectedUrl = selected === "custom" ? custom.trim() : mirrors.find(mirror => mirror.id === selected)?.url;
  const probe = async () => {
    setProbing(true); setError(null);
    try { const value = await api.probeFfmpegMirrors(custom || null); setProbes(value); onNotify(t("deps.probed")); } catch (e) { setError(errorText(e)); } finally { setProbing(false); }
  };
  const choosePath = async (key: "ffmpegPath" | "ffprobePath") => {
    try { const path = await api.pickExecutable(key === "ffmpegPath" ? "FFmpeg" : "FFprobe"); if (path) onChange({ ...settings, [key]: path }); } catch (e) { setError(errorText(e)); }
  };
  const mirrorName = (mirror: FfmpegMirror) => { const key = `deps.${mirror.id}`; return t(key) === key ? mirror.name : t(key); };
  return <><Section title={t("deps.title")} description={t("deps.subtitle")} actions={<button className="btn btn-sm" disabled={detecting || installing} onClick={() => { setDetecting(true); void onRefreshTools().catch(e => setError(errorText(e))).finally(() => setDetecting(false)); }}>{detecting ? <Spinner size={13}/> : <RefreshCw size={13}/>} {t("deps.detect")}</button>}><ErrorNotice error={error}/><ToolCards tools={tools}/><p className="small text-dim">{t("deps.priority")}</p><div className="form-2">{(["ffmpegPath", "ffprobePath"] as const).map(key => <Field label={`${key === "ffmpegPath" ? "FFmpeg" : "FFprobe"} · ${t("deps.manual")}`} key={key}><div className="input-with-button"><input className="mono" value={settings[key]} onChange={event => onChange({ ...settings, [key]: event.target.value })}/><button className="btn btn-sm" onClick={() => void choosePath(key)}><FolderOpen size={13}/>{t("deps.browse")}</button></div></Field>)}</div></Section>
    <Section title={t("deps.mirrors")} actions={<><button className="btn btn-sm" disabled={probing || installing} onClick={() => void probe()}>{probing ? <Spinner size={13}/> : <Gauge size={14}/>} {t("deps.probe")}</button><button className="btn btn-primary btn-sm" disabled={installing || !selectedUrl || !/^https?:\/\//i.test(selectedUrl)} onClick={() => { if (selectedUrl) void onInstall(selectedUrl).catch(e => setError(errorText(e))); }}>{installing ? <Spinner size={13}/> : <Download size={14}/>} {t(installing ? "deps.installing" : "deps.install")}</button></>}>
      <InstallProgress progress={progress}/>
      {mirrors.map(mirror => { const result = probes.find(probe => probe.id === mirror.id); return <button key={mirror.id} className={`mirror-row ${selected === mirror.id ? "active" : ""}`} onClick={() => setSelected(mirror.id)} disabled={installing}><span><strong><Package size={14}/>{mirrorName(mirror)}</strong><small>{t(mirror.region === "cn" ? "deps.cn" : "deps.global")}</small></span><span className="mono mirror-url" title={mirror.url}>{mirror.url}</span><span className={`badge badge-${result ? result.ok ? "success" : "danger" : "muted"}`} title={result?.error || ""}>{probing ? <Spinner size={12}/> : result ? result.ok ? `${result.latencyMs ?? 0} ms` : t("deps.failed") : t("deps.unchecked")}</span><span className={`mirror-choice ${selected === mirror.id ? "accent-text" : "text-dim"}`}>{t(selected === mirror.id ? "deps.selected" : "deps.select")}</span></button>; })}
      {!mirrors.length && <p className="text-muted">{t("deps.noMirrors")}</p>}
      <div className={`custom-mirror ${selected === "custom" ? "active" : ""}`}><label className="custom-mirror-label"><input type="radio" name="mirror" checked={selected === "custom"} disabled={installing} onChange={() => setSelected("custom")}/>{t("deps.custom")}</label><Field label={t("deps.custom")} hint={t("deps.customHint")}><input className="mono" type="url" value={custom} disabled={installing} placeholder="https://mirror.example/ffmpeg.zip" onFocus={() => setSelected("custom")} onChange={event => setCustom(event.target.value)}/></Field></div>
    </Section></>;
}
