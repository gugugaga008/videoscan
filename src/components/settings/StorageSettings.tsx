import { useCallback, useEffect, useState } from "react";
import { Archive, Database, FolderOpen, HardDrive, RefreshCw, Trash2 } from "lucide-react";
import { api } from "../../api";
import { useI18n } from "../../i18n";
import type { AppSettings, ProjectSummary, StorageStats } from "../../types";
import { Modal } from "../common/Modal";
import { ErrorNotice, Field, Section, Spinner, errorText, formatBytes } from "../common/UI";

export function StorageSettings({ settings, projects, onChange, onSaveSettings, onChanged, onNotify }: { settings: AppSettings; projects: ProjectSummary[]; onChange: (settings: AppSettings) => void; onSaveSettings: (settings: AppSettings) => Promise<void>; onChanged: () => Promise<void>; onNotify: (message: string) => void }) {
  const { t } = useI18n();
  const [directory, setDirectory] = useState(settings.storage.dataDir || settings.workspaceDir);
  const [migrate, setMigrate] = useState(true);
  const [stats, setStats] = useState<StorageStats | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [cleanup, setCleanup] = useState(false);
  const [cleanupProject, setCleanupProject] = useState("");
  useEffect(() => setDirectory(settings.storage.dataDir || settings.workspaceDir), [settings.storage.dataDir, settings.workspaceDir]);
  const refreshStats = useCallback(async () => { try { setStats(await api.getStorageStats()); } catch (e) { setError(errorText(e)); } }, []);
  useEffect(() => { void refreshStats(); }, [refreshStats]);
  const applyDirectory = async () => {
    if (!directory.trim()) return;
    setBusy("migrate"); setError(null);
    try {
      if (directory.trim() !== (settings.storage.dataDir || settings.workspaceDir)) await api.changeDataDir(directory.trim(), migrate);
      const current = await api.getSettings();
      await onSaveSettings({ ...current, storage: { ...current.storage, storageLayout: settings.storage.storageLayout } });
      await onChanged(); await refreshStats(); onNotify(t("storage.changed"));
    } catch (e) { setError(errorText(e)); } finally { setBusy(null); }
  };
  const clean = async () => {
    setBusy("cleanup"); setError(null);
    try { const result = await api.cleanupIntermediateFrames(cleanupProject || null); await refreshStats(); await onChanged(); setCleanup(false); onNotify(t("storage.cleaned", { count: result.deletedFiles, size: formatBytes(result.freedBytes) })); }
    catch (e) { setError(errorText(e)); } finally { setBusy(null); }
  };
  const backup = async () => {
    setError(null);
    try { const path = await api.pickSaveBackup(); if (!path) return; setBusy("backup"); const saved = await api.exportDataBackup(path); onNotify(t("storage.backedUp", { path: saved })); await refreshStats(); } catch (e) { setError(errorText(e)); } finally { setBusy(null); }
  };
  const segments: { key: keyof StorageStats; label: string; color: string }[] = [
    { key: "framesBytes", label: "frames", color: "var(--accent)" }, { key: "detailFramesBytes", label: "detailFrames", color: "var(--violet)" },
    { key: "rejectedFramesBytes", label: "rejectedFrames", color: "var(--rose)" }, { key: "sheetsBytes", label: "sheets", color: "var(--amber)" },
    { key: "coversBytes", label: "covers", color: "var(--accent-2)" }, { key: "exportsBytes", label: "exports", color: "#14b8a6" },
    { key: "databaseBytes", label: "database", color: "var(--emerald)" }, { key: "reportsBytes", label: "reports", color: "#84cc16" },
    { key: "otherBytes", label: "other", color: "var(--text-dim)" },
  ];
  return <><ErrorNotice error={error}/><Section title={t("storage.title")} description={t("storage.subtitle")}><Field label={t("storage.root")}><div className="input-with-button"><input className="mono" value={directory} disabled={!!busy} onChange={event => setDirectory(event.target.value)}/><button className="btn" disabled={!!busy} onClick={() => { void api.pickFolder(t("storage.choose")).then(path => { if (path) setDirectory(path); }).catch(e => setError(errorText(e))); }}><FolderOpen size={14}/>{t("storage.choose")}</button><button className="btn" disabled={!!busy || !settings.storage.dataDir} onClick={() => { void api.openInOs(settings.storage.dataDir).catch(e => setError(errorText(e))); }}>{t("common.openFolder")}</button></div></Field><div className="form-2"><Field label={t("storage.layout")}><select value={settings.storage.storageLayout} disabled={!!busy} onChange={event => onChange({ ...settings, storage: { ...settings.storage, storageLayout: event.target.value } })}><option value="by_project">{t("storage.byProject")}</option><option value="flat">{t("storage.flat")}</option></select></Field><Field label={t("storage.strategy")}><select value={migrate ? "migrate" : "fresh"} disabled={!!busy} onChange={event => setMigrate(event.target.value === "migrate")}><option value="migrate">{t("storage.migrate")}</option><option value="fresh">{t("storage.fresh")}</option></select></Field></div><div className="info-callout"><Database size={17}/>{t("storage.migrationHint")}</div><div className="actions justify-end"><button className="btn btn-primary" disabled={!!busy || !directory.trim()} onClick={() => void applyDirectory()}>{busy === "migrate" ? <Spinner/> : <HardDrive size={14}/>} {t(busy === "migrate" ? "storage.migrating" : "storage.apply")}</button></div></Section>
    <Section title={t("storage.stats")} description={stats ? t("storage.total", { size: formatBytes(stats.totalBytes) }) : t("common.loading")} actions={<><button className="icon-btn" title={t("common.refresh")} disabled={!!busy} onClick={() => void refreshStats()}><RefreshCw size={15}/></button><button className="btn btn-sm btn-soft" disabled={!!busy} onClick={() => setCleanup(true)}><Trash2 size={13}/>{t("storage.cleanup")}</button></>}><div className="storage-bar">{stats && segments.map(({ key, label, color }) => { const size = Number(stats[key]); return size > 0 ? <div key={key} style={{ width: `${size / Math.max(1, stats.totalBytes) * 100}%`, background: color }} title={`${t(`storage.${label}`)} ${formatBytes(size)}`}/> : null; })}</div><div className="storage-legend">{segments.map(({ key, label, color }) => <div key={key}><span className="dot" style={{ background: color }}/><span>{t(`storage.${label}`)}</span><strong className="mono">{formatBytes(Number(stats?.[key] ?? 0))}</strong></div>)}</div>{stats?.totalBytes === 0 && <p className="small text-muted">{t("storage.emptyStats")}</p>}</Section>
    <Section title={t("storage.backup")} description={t("storage.backupHint")} actions={<button className="btn btn-primary btn-sm" disabled={!!busy} onClick={() => void backup()}>{busy === "backup" ? <Spinner size={13}/> : <Archive size={14}/>} {t("storage.backup")}</button>}><div className="backup-visual"><Archive size={25}/><span className="mono">ZIP · SQLite · JSON · Markdown</span></div></Section>
    {cleanup && <Modal title={t("storage.cleanupTitle")} onClose={() => setCleanup(false)} busy={busy === "cleanup"} footer={<><button className="btn" disabled={!!busy} onClick={() => setCleanup(false)}>{t("common.cancel")}</button><button className="btn btn-danger" disabled={!!busy} onClick={() => void clean()}>{busy === "cleanup" && <Spinner/>}{t("storage.cleanup")}</button></>}><p className="text-muted">{t("storage.cleanupHint")}</p><ErrorNotice error={error}/><Field label={t("storage.cleanupScope")}><select value={cleanupProject} onChange={event => setCleanupProject(event.target.value)}><option value="">{t("storage.allProjects")}</option>{projects.map(project => <option key={project.id} value={project.id}>{project.name}</option>)}</select></Field></Modal>}
  </>;
}
