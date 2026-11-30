import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { AlertCircle, ArrowRightLeft, CheckCircle2, FolderInput, RefreshCw, Trash2, X } from "lucide-react";
import { api } from "./api";
import { setLanguage, useI18n } from "./i18n";
import { videoTitle, type SchedulerStatus, type UpdateCheckResult, type AppearanceSettings, type AppSettings, type BatchDeleteResult, type FfmpegInstallProgress, type ImportResult, type MainPage, type PipelineProgressEvent, type ProjectSummary, type PromptPreset, type ProviderConfig, type QueueSnapshot, type ToolStatus, type VideoRecord } from "./types";
import { BrandLogo } from "./components/common/BrandLogo";
import { ErrorBoundary } from "./components/common/ErrorBoundary";
import { frontendErrorText, reportFrontendFailure, sanitizeFrontendError, setFrontendSecrets } from "./components/common/frontendErrors";
import { IconRail } from "./components/common/IconRail";
import { Modal } from "./components/common/Modal";
import { OnboardingModal } from "./components/common/OnboardingModal";
import { Titlebar } from "./components/common/Titlebar";
import { ErrorNotice, Field, Spinner, errorText } from "./components/common/UI";
import type { VideoActions } from "./components/common/VideoCard";
import { ProjectBrowser } from "./components/library/ProjectBrowser";
import { ProjectModal } from "./components/library/ProjectModal";
import { ProjectSidebar, type LibraryScope } from "./components/library/ProjectSidebar";
import { isInFolder } from "./components/library/filters";
import { appendProgressEvent } from "./components/queue/progress";
import "./styles/v11.css";
import "./styles/m8.css";
import "./styles/scheduler.css";
import { PromptStudioView } from "./components/prompts/PromptStudioView";
import { TaskQueueView } from "./components/queue/TaskQueueView";
import { GlobalSearchView } from "./components/search/GlobalSearchView";
const SettingsLayout = lazy(() => import("./components/settings/SettingsLayout").then(module => ({ default: module.SettingsLayout })));
const VideoStudio = lazy(() => import("./components/studio/VideoStudio").then(module => ({ default: module.VideoStudio })));
import { TagsExplorerView } from "./components/tags/TagsExplorerView";

const emptyQueue: QueueSnapshot = { tasks: [], extractRunning: 0, extractLimit: 2, vlmRunning: 0, vlmLimit: 3 };
interface Toast { id: number; message: string }
export default function App() {
  const { t } = useI18n();
  const [page, setPage] = useState<MainPage>("library");
  const [navigationTarget, setNavigationTarget] = useState("");
  const [updateCheck,setUpdateCheck]=useState<UpdateCheckResult|null>(null);
  const checkedOnStartup=useRef(false);
  const pageRef = useRef(page); pageRef.current = page;
  const [settings, setSettings] = useState<AppSettings | null>(null);
  const settingsRef = useRef<AppSettings | null>(null);
  const [videos, setVideos] = useState<VideoRecord[]>([]);
  const [projects, setProjects] = useState<ProjectSummary[]>([]);
  const [providers, setProviders] = useState<ProviderConfig[]>([]);
  const [presets, setPresets] = useState<PromptPreset[]>([]);
  const [tools, setTools] = useState<ToolStatus | null>(null);
  const [queue, setQueue] = useState<QueueSnapshot>(emptyQueue);
  const [scheduler,setScheduler]=useState<SchedulerStatus|null>(null);
  const [events, setEvents] = useState<PipelineProgressEvent[]>([]);
  const [scope, setScope] = useState<LibraryScope>({ kind: "all" });
  const scopeRef = useRef(scope); scopeRef.current = scope;
  const [selectedVideo, setSelectedVideo] = useState<VideoRecord | null>(null);
  const selectedRef = useRef(selectedVideo); selectedRef.current = selectedVideo;
  const [initialSeek, setInitialSeek] = useState<number | undefined>();
  const [focusToken, setFocusToken] = useState(0);
  const [onboarding, setOnboarding] = useState(false);
  const [projectEditor, setProjectEditor] = useState<ProjectSummary | "new" | null>(null);
  const [deleteProject, setDeleteProject] = useState<ProjectSummary | null>(null);
  const [deleteVideos, setDeleteVideos] = useState<VideoRecord[] | null>(null);
  const [deleteResult, setDeleteResult] = useState<BatchDeleteResult | null>(null);
  const [forceRunning, setForceRunning] = useState(false);
  const deleteBusyRef = useRef(false);
  const [moveVideos, setMoveVideos] = useState<VideoRecord[] | null>(null);
  const [moveTarget, setMoveTarget] = useState("default");
  const [deleteArtifacts, setDeleteArtifacts] = useState(false);
  const [modalBusy, setModalBusy] = useState(false);
  const [modalError, setModalError] = useState<string | null>(null);
  const [importing, setImporting] = useState(false);
  const importingRef = useRef(false);
  const [dragActive, setDragActive] = useState(false);
  const [sidebarCollapsed, setSidebarCollapsed] = useState(false);
  const [installProgress, setInstallProgress] = useState<FfmpegInstallProgress | null>(null);
  const [installing, setInstalling] = useState(false);
  const installRef = useRef(false);
  const [toasts, setToasts] = useState<Toast[]>([]);
  const toastId = useRef(0);
  const toastTimers = useRef<ReturnType<typeof setTimeout>[]>([]);
  const [loading, setLoading] = useState(true);
  const [startupError, setStartupError] = useState<string | null>(null);
  const [dataError, setDataError] = useState<string | null>(null);
  const [revision, setRevision] = useState(0);
  const saveChain = useRef<Promise<unknown>>(Promise.resolve());
  const initialized = useRef(false);
  const notify = useCallback((message: string) => {
    const id = ++toastId.current;
    setToasts(previous => [...previous.slice(-3), { id, message: sanitizeFrontendError(message) }]);
    toastTimers.current.push(setTimeout(() => setToasts(previous => previous.filter(item => item.id !== id)), 5200));
  }, []);
  const handleError = useCallback((error: unknown) => notify(t("common.error", { error: frontendErrorText(error) })), [notify, t]);
  const applySettings = useCallback((value: AppSettings) => { settingsRef.current = value; setSettings(value); setLanguage(value.appearance.language); }, []);
  useEffect(() => {
    setFrontendSecrets([settings?.overviewModel.apiKey ?? "", settings?.detailModel.apiKey ?? "", ...providers.flatMap(provider => [provider.apiKey, ...Object.values(provider.headers)])]);
  }, [settings, providers]);
  const refreshVideos = useCallback(async () => {
    const [list, listProjects] = await Promise.all([api.listVideos(), api.listProjects()]);
    setVideos(list); setProjects(listProjects); setRevision(value => value + 1);
    const current = selectedRef.current;
    if (current) { const updated = list.find(video => video.id === current.id); if (updated) setSelectedVideo(updated); else setSelectedVideo(null); }
  }, []);
  const refreshQueue = useCallback(async () => { setQueue(await api.listQueueTasks()); }, []);
  const refreshScheduler=useCallback(async()=>{setScheduler(await api.getSchedulerStatus());},[]);
  const refreshTools = useCallback(async () => { setTools(await api.getToolStatus()); }, []);
  const refreshProviders = useCallback(async () => { const [list, current] = await Promise.all([api.listProviders(), api.getSettings()]); setProviders(list); applySettings(current); }, [applySettings]);
  const refreshAll = useCallback(async () => {
    const [cfg, list, projectList, providerList, presetList, toolStatus, snapshot, scheduleStatus] = await Promise.all([api.getSettings(), api.listVideos(), api.listProjects(), api.listProviders(), api.getPromptPresets(), api.getToolStatus(), api.listQueueTasks(),api.getSchedulerStatus()]);
    setScheduler(scheduleStatus);
    applySettings(cfg); setVideos(list); setProjects(projectList); setProviders(providerList); setPresets(presetList); setTools(toolStatus); setQueue(snapshot); setRevision(value => value + 1);
    if (selectedRef.current) setSelectedVideo(list.find(video => video.id === selectedRef.current?.id) ?? null);
  }, [applySettings]);
  const initialize = useCallback(async () => {
    setLoading(true); setStartupError(null); setDataError(null);
    try {
      const cfg = await api.getSettings(); applySettings(cfg);
      const outcomes = await Promise.allSettled([api.listVideos(), api.listProjects(), api.listProviders(), api.getPromptPresets(), api.getToolStatus(), api.listQueueTasks(),api.getSchedulerStatus()] as const);
      const [v, p, pr, ps, tool, q,sch] = outcomes;
      if(sch.status==="fulfilled")setScheduler(sch.value);
      if (v.status === "fulfilled") setVideos(v.value);
      if (p.status === "fulfilled") setProjects(p.value);
      if (pr.status === "fulfilled") setProviders(pr.value);
      if (ps.status === "fulfilled") setPresets(ps.value);
      if (tool.status === "fulfilled") setTools(tool.value);
      if (q.status === "fulfilled") setQueue(q.value);
      const failures = outcomes.filter(result => result.status === "rejected") as PromiseRejectedResult[];
      if (failures.length) setDataError(failures.map(result => errorText(result.reason)).join(" · "));
      if (!initialized.current && (!cfg.appearance.onboardingCompleted || (pr.status === "fulfilled" && !pr.value.some(provider => provider.apiKey || /localhost|127\.0\.0\.1/.test(provider.baseUrl)) && tool.status === "fulfilled" && !tool.value.ffmpegFound))) setOnboarding(true);
      initialized.current = true;
    } catch (e) { setStartupError(errorText(e)); } finally { setLoading(false); }
  }, [applySettings]);
  useEffect(() => { void initialize(); return () => { toastTimers.current.forEach(clearTimeout); }; }, [initialize]);
  useEffect(() => {
    if (!settings) return;
    const appearance = settings.appearance;
    const system = window.matchMedia("(prefers-color-scheme: light)");
    const update = () => { document.documentElement.dataset.theme = appearance.theme === "system" ? system.matches ? "light" : "dark" : appearance.theme; };
    update(); document.documentElement.dataset.density = appearance.density; document.documentElement.dataset.reduceMotion = String(appearance.reduceMotion); document.documentElement.lang = appearance.language;
    system.addEventListener("change", update); return () => system.removeEventListener("change", update);
  }, [settings?.appearance]);
  const saveSettings = useCallback(async (next: AppSettings) => {
    const job = saveChain.current.catch(() => {}).then(async () => { const saved = await api.saveSettings(next); applySettings(saved); });
    saveChain.current = job;
    await job;
  }, [applySettings]);
  const changeAppearance = useCallback((patch: Partial<AppearanceSettings>) => {
    const current = settingsRef.current; if (!current) return;
    const next = { ...current, appearance: { ...current.appearance, ...patch } }; applySettings(next);
    void saveSettings(next).catch(async e => { handleError(e); const actual = await api.getSettings().catch(() => null); if (actual) applySettings(actual); });
  }, [applySettings, saveSettings, handleError]);
  useEffect(()=>{if(!settings||checkedOnStartup.current||!api.isDesktop())return;checkedOnStartup.current=true;if(settings.updater.autoCheckOnStartup){void api.checkAppUpdate().then(setUpdateCheck).catch(()=>{/* Backend recorded the full redacted failure; startup checks remain silent. */});}},[settings]);
  const navigate = useCallback((target: string) => {
    const [route] = target.split(/[?:]/);
    if (!["library", "search", "tags", "queue", "prompts", "settings"].includes(route)) return;
    setPage(route as MainPage); setNavigationTarget(target);
    if (route === "search") setFocusToken(value => value + 1);
    if (route === "library") { setSelectedVideo(null); setInitialSeek(undefined); }
    window.location.hash = target;
    window.dispatchEvent(new CustomEvent("videoscan:navigate", { detail: { target } }));
  }, []);
  useEffect(() => {
    const suppressNativeContextMenu = (event: MouseEvent) => {
      const target = event.target instanceof Element ? event.target : null;
      const editable = !!target?.closest("input, textarea, [contenteditable]:not([contenteditable='false'])");
      if (!editable && !window.getSelection()?.toString().trim()) event.preventDefault();
    };
    const report = (error: unknown, source: string) => {
      void reportFrontendFailure("ui", error, { source, route: pageRef.current, target: window.location.hash, videoId: selectedRef.current?.id }).then(result => {
        notify(t(`recovery.global.${result.status}`));
      });
    };
    const rejection = (event: PromiseRejectionEvent) => { event.preventDefault(); report(event.reason, "unhandledrejection"); };
    const failure = (event: ErrorEvent) => { event.preventDefault(); report(event.error || event.message, "error"); };
    window.addEventListener("contextmenu", suppressNativeContextMenu);
    window.addEventListener("unhandledrejection", rejection);
    window.addEventListener("error", failure);
    return () => { window.removeEventListener("contextmenu", suppressNativeContextMenu); window.removeEventListener("unhandledrejection", rejection); window.removeEventListener("error", failure); };
  }, [notify, t]);
  useEffect(() => { const keydown = (event: KeyboardEvent) => { if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "k") { event.preventDefault(); navigate("search"); } }; window.addEventListener("keydown", keydown); return () => window.removeEventListener("keydown", keydown); }, [navigate]);
  const importPaths = useCallback(async (paths: string[], recursive = true, projectId?: string, stayInView = false) => {
    if (!paths.length || importingRef.current) return;
    importingRef.current = true; setImporting(true); setDragActive(false);
    try { const current = scopeRef.current; const result = await api.importVideos(paths, projectId ?? (current.kind === "project" ? current.id : "default"), recursive); await refreshVideos(); notify(t("library.importResult", { imported: result.imported.length, skipped: result.skippedDuplicates.length, relocated: result.relocated.length })); if (!stayInView) { setPage("library"); setSelectedVideo(null); } }
    catch (e) { handleError(e); } finally { importingRef.current = false; setImporting(false); }
  }, [refreshVideos, notify, handleError, t]);
  const importPathsRef = useRef(importPaths); importPathsRef.current = importPaths;
  useEffect(() => {
    if (!api.isDesktop()) return;
    let disposed = false; const unlisteners: (() => void)[] = []; let videoTimer: ReturnType<typeof setTimeout> | undefined;
    let eventTimer: ReturnType<typeof setTimeout> | undefined;
    let pendingEvents: PipelineProgressEvent[] = [];
    const flushEvents = () => { eventTimer = undefined; const batch = pendingEvents; pendingEvents = []; if (!disposed && batch.length) setEvents(previous => batch.reduce(appendProgressEvent, previous)); };
    const pendingVideoIds=new Set<string>();
    const previousTasks=new Map<string,{status:string;stage:string}>();
    const subscribe = (subscription: Promise<() => void>) => { void subscription.then(fn => { if (disposed) fn(); else unlisteners.push(fn); }).catch(error => { if (!disposed) notify(errorText(error)); }); };
    const scheduleRefresh = (videoId:string) => {
      pendingVideoIds.add(videoId);if(videoTimer)return;
      videoTimer=setTimeout(()=>{videoTimer=undefined;const ids=[...pendingVideoIds];pendingVideoIds.clear();
        void Promise.all(ids.map(id=>api.getVideo(id))).then(records=>{if(disposed)return;const updates=new Map(records.filter((v):v is VideoRecord=>!!v).map(v=>[v.id,v]));
          setVideos(previous=>previous.map(v=>updates.get(v.id)??v));const current=selectedRef.current;if(current&&updates.has(current.id))setSelectedVideo(updates.get(current.id)!);setRevision(value=>value+1);
        }).catch(error=>{if(!disposed)setDataError(errorText(error));});
      },400);
    };
    subscribe(api.onProgress(event => {
      pendingEvents.push(event);
      if (!eventTimer) eventTimer = setTimeout(flushEvents, 80);
      if(event.stage==="extract_committed"||event.stage==="done")scheduleRefresh(event.videoId);
    }));
    subscribe(api.onQueueUpdated(snapshot => { setQueue(snapshot);
      for(const task of snapshot.tasks){const prev=previousTasks.get(task.id);if(!prev||prev.status!==task.status||prev.stage!==task.currentStage)scheduleRefresh(task.videoId);previousTasks.set(task.id,{status:task.status,stage:task.currentStage});}
    }));
    subscribe(api.onCoversUpdated(updates=>{const covers=new Map(updates.map(update=>[update.videoId,update.coverPath]));setVideos(previous=>previous.map(video=>covers.has(video.id)?{...video,coverPath:covers.get(video.id)!}:video));const current=selectedRef.current;if(current&&covers.has(current.id))setSelectedVideo({...current,coverPath:covers.get(current.id)!});}));
    subscribe(api.onInstallProgress(progress => setInstallProgress(progress)));
    subscribe(api.onUpdateChecked(setUpdateCheck));
    subscribe(api.onSchedulerUpdated(setScheduler));
    subscribe(api.onFileDrop(paths => { if (paths === null) setDragActive(false); else if (paths.length === 0) setDragActive(true); else { setDragActive(false); void importPathsRef.current(paths); } }));
    return () => { disposed = true; unlisteners.forEach(fn => fn()); if (videoTimer) clearTimeout(videoTimer); if (eventTimer) clearTimeout(eventTimer); };
  }, [notify]);
  const handleImport = (folder: boolean) => { void (folder ? api.pickFolder().then(path => path ? [path] : []) : api.pickVideoFiles()).then(paths => importPaths(paths, folder)).catch(handleError); };
  const syncFolders = async () => {
    if (importingRef.current) return;
    importingRef.current = true; setImporting(true);
    try {
      const ids = scope.kind === "project" ? [scope.id] : projects.filter(project => project.linkedFolders.length).map(project => project.id);
      const summary: ImportResult = { imported: [], skippedDuplicates: [], relocated: [] };
      for (const id of ids) { const result = await api.syncProjectFolders(id); summary.imported.push(...result.imported); summary.skippedDuplicates.push(...result.skippedDuplicates); summary.relocated.push(...result.relocated); }
      await refreshVideos(); notify(t("library.importResult", { imported: summary.imported.length, skipped: summary.skippedDuplicates.length, relocated: summary.relocated.length }));
    } catch (e) { handleError(e); } finally { importingRef.current = false; setImporting(false); }
  };
  const openVideo = useCallback((video: VideoRecord, seek?: number) => { setInitialSeek(seek); setSelectedVideo(video); setPage("library"); }, []);
  const openVideoId = (id: string, seek?: number) => { void api.getVideo(id).then(video => { if (!video) throw new Error(t("common.unavailable")); openVideo(video, seek); }).catch(handleError); };
  const enqueue = useCallback(async (ids: string[]) => { if (!ids.length) return; try { const tasks = await api.enqueueTasks(ids, "full"); await refreshQueue(); notify(t("library.queued", { count: tasks.length })); } catch (e) { handleError(e); } }, [refreshQueue, notify, t, handleError]);
  const requestDelete = useCallback((items: VideoRecord[]) => {
    if (!items.length || deleteBusyRef.current) return;
    setDeleteVideos(items); setDeleteArtifacts(false); setForceRunning(false); setDeleteResult(null); setModalError(null);
  }, []);
  const actions = useMemo<VideoActions>(() => ({ onOpen: openVideo, onStar: video => { void api.toggleVideoStar(video.id, !video.starred).then(updated => { setVideos(previous => previous.map(item => item.id === updated.id ? updated : item)); setRevision(value => value + 1); }).catch(handleError); }, onEnqueue: video => { void enqueue([video.id]); }, onMove: video => { setMoveTarget(video.projectId); setMoveVideos([video]); setModalError(null); }, onDelete: video => requestDelete([video]), onError: handleError }), [openVideo, enqueue, handleError, requestDelete]);
  const install = useCallback(async (url: string) => {
    if (installRef.current) return;
    installRef.current = true; setInstalling(true); setInstallProgress(null);
    try { const status = await api.installFfmpegFromMirror(url); setTools(status);await api.backfillMissingCovers(); notify(t("deps.installed")); }
    catch (e) { setInstallProgress(previous => ({ stage: "error", downloadedBytes: previous?.downloadedBytes ?? 0, totalBytes: previous?.totalBytes ?? 0, percent: previous?.percent ?? 0, speedBps: 0, message: errorText(e) })); throw e; }
    finally { installRef.current = false; setInstalling(false); }
  }, [notify, t]);
  const modalAction = async (action: () => Promise<void>) => { setModalBusy(true); setModalError(null); try { await action(); } catch (e) { setModalError(errorText(e)); } finally { setModalBusy(false); } };
  const confirmDeleteVideos = async () => {
    if (!deleteVideos?.length || deleteBusyRef.current) return;
    deleteBusyRef.current = true; setModalBusy(true); setModalError(null); setDeleteResult(null);
    const targets = deleteVideos;
    try {
      const result = await api.deleteVideos(targets.map(video => video.id), deleteArtifacts, forceRunning);
      const deleted = new Set(result.deletedIds);
      setVideos(previous => previous.filter(video => !deleted.has(video.id)));
      setQueue(previous => ({ ...previous, tasks: previous.tasks.filter(task => !deleted.has(task.videoId)) }));
      if (selectedRef.current && deleted.has(selectedRef.current.id)) setSelectedVideo(null);
      setRevision(value => value + 1); setDeleteResult(result);
      const remaining = targets.filter(video => !deleted.has(video.id));
      const refreshes = await Promise.allSettled([refreshVideos(), refreshQueue()]);
      const refreshErrors = refreshes.flatMap(result => result.status === "rejected" ? [frontendErrorText(result.reason)] : []);
      if (refreshErrors.length) setModalError(t("library.deleteRefreshFailed", { error: refreshErrors.join(" · ") }));
      notify(t("library.deleteSummary", { deleted: result.deletedIds.length, skipped: result.skippedRunning.length, failed: result.failed.length }));
      if (!remaining.length && !refreshErrors.length) setDeleteVideos(null);
      else setDeleteVideos(remaining);
    } catch (failure) { setModalError(frontendErrorText(failure)); }
    finally { deleteBusyRef.current = false; setModalBusy(false); }
  };
  const deletingRunning = deleteVideos?.filter(video => queue.tasks.some(task => task.videoId === video.id && task.status === "running") || ["extracting", "overviewing", "detailing", "enriching", "running"].includes(video.status)) ?? [];
  const runningCount = queue.tasks.filter(task => task.status === "running").length;
  const queuedCount = queue.tasks.filter(task => task.status === "queued").length;
  const projectName = scope.kind === "project" ? projects.find(project => project.id === scope.id)?.name : undefined;
  const breadcrumb = [t(`nav.${page}`), ...(page === "library" && projectName ? [projectName] : []), ...(page === "library" && selectedVideo ? [videoTitle(selectedVideo)] : [])];

  if (!settings || startupError) return <div className="startup-screen"><BrandLogo size={72}/><h1>{t(startupError ? "startup.error" : "startup.title")}</h1><p>{t(startupError ? "startup.errorHint" : "startup.description")}</p>{startupError ? <><div className="startup-error mono">{startupError}</div><button className="btn btn-primary" onClick={() => void initialize()}><RefreshCw size={15}/>{t("common.retry")}</button></> : <Spinner size={26}/>}</div>;
  return <div className="window-shell">
    <Titlebar scheduler={scheduler} onSchedule={()=>navigate("queue:schedule")} hasUpdate={updateCheck?.hasUpdate??false} onUpdater={()=>navigate("settings:updater")} breadcrumb={breadcrumb} running={runningCount} queued={queuedCount} appearance={settings.appearance} onSearch={() => navigate("search")} onQueue={() => navigate("queue")} onGuide={() => setOnboarding(true)} onAppearance={changeAppearance} onNotify={notify}/>
    <div className="body-shell"><IconRail hasUpdate={updateCheck?.hasUpdate??false} page={page} running={runningCount} queued={queuedCount} onNavigate={navigate}/><div className="workspace-shell">{dataError && <div className="workspace-error"><AlertCircle size={15}/><span>{dataError}</span><button className="text-btn" onClick={() => { void refreshAll().then(() => setDataError(null)).catch(e => setDataError(errorText(e))); }}>{t("common.retry")}</button><button className="icon-btn" aria-label={t("common.close")} onClick={() => setDataError(null)}><X size={14}/></button></div>}
      <ErrorBoundary stage="ui:workspace" resetKey={`${page}:${selectedVideo?.id ?? ""}`} onNavigate={navigate}>
        <Suspense fallback={<div className="page-loading"><Spinner size={26}/><span>{t("common.loading")}</span></div>}>{loading ? <div className="page-loading"><Spinner size={26}/><span>{t("common.loading")}</span></div> : <>
          {page === "library" && <ErrorBoundary stage="ui:library" resetKey={`library:${selectedVideo?.id ?? JSON.stringify(scope)}`} onNavigate={navigate}><div className="library-layout">
            {!sidebarCollapsed && <ProjectSidebar projects={projects} videos={videos} scope={scope} importing={importing}
              onScope={next => { setScope(next); setSelectedVideo(null); }} onImport={handleImport} onSync={() => void syncFolders()}
              onCreate={() => setProjectEditor("new")} onEdit={setProjectEditor} onDelete={project => { setDeleteProject(project); setMoveTarget("default"); setModalError(null); }} onCollapse={() => setSidebarCollapsed(true)}
              onRescanFolder={path => { void importPaths([path], true, scope.kind === "project" ? scope.id : "default", true); }}
              onAnalyzeFolder={path => { const activeIds = new Set(queue.tasks.filter(task => ["running", "queued", "paused"].includes(task.status)).map(task => task.videoId)); void enqueue(videos.filter(video => isInFolder(video, path) && ["idle", "error", "failed", "paused", "extracted", "overview_done", "cancelled"].includes(video.status) && !activeIds.has(video.id)).map(video => video.id)); }}
              onRemoveFolder={path => requestDelete(videos.filter(video => isInFolder(video, path)))} onError={handleError}/>}
            {selectedVideo ? <ErrorBoundary stage="ui:studio" resetKey={selectedVideo.id} onNavigate={navigate}><VideoStudio key={`${selectedVideo.id}-${initialSeek ?? "default"}`} video={selectedVideo} onBack={() => { setSelectedVideo(null); setInitialSeek(undefined); }} onRefresh={refreshVideos} onNotify={notify} initialSeek={initialSeek}/></ErrorBoundary>
              : <ProjectBrowser videos={videos} projects={projects} presets={presets} scope={scope} toolStatus={tools} importing={importing} dragActive={dragActive} sidebarCollapsed={sidebarCollapsed} actions={actions} onImport={handleImport} onBatch={ids => void enqueue(ids)} onMoveBatch={items => { setMoveVideos(items); setMoveTarget("default"); setModalError(null); }} onDeleteBatch={requestDelete} onExpand={() => setSidebarCollapsed(false)}/>}
          </div></ErrorBoundary>}
          {page === "search" && <ErrorBoundary stage="ui:search" resetKey={`search:${focusToken}`} onNavigate={navigate}><GlobalSearchView focusToken={focusToken} videos={videos} onOpen={openVideoId} onError={handleError}/></ErrorBoundary>}
          {page === "tags" && <ErrorBoundary stage="ui:tags" resetKey="tags" onNavigate={navigate}><TagsExplorerView projects={projects} allVideos={videos} actions={actions} revision={revision} onChanged={refreshVideos} onNotify={notify} onNavigate={navigate}/></ErrorBoundary>}
          {page === "queue" && <ErrorBoundary stage="ui:queue" resetKey="queue" onNavigate={navigate}><TaskQueueView navigationTarget={navigationTarget} scheduler={scheduler} onSchedulerRefresh={refreshScheduler} onSaveSettings={saveSettings} snapshot={queue} videos={videos} projects={projects} settings={settings} providers={providers} events={events} onRefresh={refreshQueue} onNotify={notify} onNavigate={navigate}/></ErrorBoundary>}
          {page === "prompts" && <ErrorBoundary stage="ui:prompts" resetKey="prompts" onNavigate={navigate}><PromptStudioView settings={settings} presets={presets} projects={projects} onSaveSettings={saveSettings} onPresets={next => { setPresets(next); void api.getSettings().then(applySettings).catch(handleError); }} onNotify={notify}/></ErrorBoundary>}
          {page === "settings" && <ErrorBoundary stage="ui:settings" resetKey={`settings:${navigationTarget}`} onNavigate={navigate}><SettingsLayout hasUpdate={updateCheck?.hasUpdate??false} onUpdateChecked={setUpdateCheck} {...{ navigationTarget, onNavigate: navigate }} settings={settings} providers={providers} projects={projects} tools={tools} installProgress={installProgress} installing={installing} onSave={saveSettings} onAppearance={changeAppearance} onRefreshProviders={refreshProviders} onRefreshTools={refreshTools} onDataChanged={refreshAll} onInstall={install} onNotify={notify}/></ErrorBoundary>}
        </>}</Suspense>
      </ErrorBoundary>
    </div></div>
    {dragActive && <div className="global-drop-overlay"><FolderInput size={54} strokeWidth={1.2}/><h2>{t("library.dropActive")}</h2><p>{t("library.dropHint")}</p></div>}
    {importing && <div className="import-status" role="status"><Spinner size={15}/>{t("common.working")}</div>}
    <div className="toast-stack" aria-live="polite">{toasts.map(toast => <div className="toast" key={toast.id}><CheckCircle2 size={17}/><span>{toast.message}</span><button className="icon-btn" aria-label={t("common.dismiss")} onClick={() => setToasts(previous => previous.filter(item => item.id !== toast.id))}><X size={13}/></button></div>)}</div>
    {onboarding && <OnboardingModal settings={settings} tools={tools} providers={providers} progress={installProgress} installing={installing} onInstall={install} onSave={saveSettings} onRefresh={refreshAll} onClose={() => setOnboarding(false)} onNotify={notify}/>}
    {projectEditor && <ProjectModal project={projectEditor === "new" ? undefined : projectEditor} presets={presets} onClose={() => setProjectEditor(null)} onSaved={async project => { await refreshVideos(); setScope({ kind: "project", id: project.id }); setSelectedVideo(null); notify(t("library.projectSaved")); }}/>}
    {deleteVideos && <Modal title={t(deleteResult ? "library.deleteReport" : "library.deleteConfirm", { count: deleteVideos.length })} onClose={() => setDeleteVideos(null)} busy={modalBusy} footer={<>
      <button className="btn" disabled={modalBusy} onClick={() => setDeleteVideos(null)}>{t(deleteResult ? "common.close" : "common.cancel")}</button>
      {deleteVideos.length > 0 && <button className="btn btn-danger" disabled={modalBusy} onClick={() => void confirmDeleteVideos()}>{modalBusy ? <Spinner/> : <Trash2 size={14}/>} {t(deleteResult ? "library.retryDeleteRemaining" : "library.deleteSelected", { count: deleteVideos.length })}</button>}
    </>}>
      <ErrorNotice error={modalError}/><p className="text-muted">{t("library.removeHint")}</p>
      {deleteVideos.length > 0 && <><ol className="delete-file-list">{deleteVideos.slice(0, 5).map(video => <li key={video.id} title={video.filePath}>{video.filename}</li>)}</ol>{deleteVideos.length > 5 && <p className="small text-muted">{t("library.moreDeleteFiles", { count: deleteVideos.length - 5 })}</p>}
        <label className="checkbox-row"><input type="checkbox" checked={deleteArtifacts} disabled={modalBusy} onChange={event => setDeleteArtifacts(event.target.checked)}/>{t("library.deleteArtifactsSafe")}</label>
        {deletingRunning.length > 0 && <div className="delete-running-notice"><p>{t("library.runningDeleteHint", { count: deletingRunning.length })}</p><label className="checkbox-row"><input type="checkbox" checked={forceRunning} disabled={modalBusy} onChange={event => setForceRunning(event.target.checked)}/>{t("library.forceRunning")}</label></div>}
      </>}
      {deleteResult && <div className="delete-result" role="status"><strong>{t("library.deleteSummary", { deleted: deleteResult.deletedIds.length, skipped: deleteResult.skippedRunning.length, failed: deleteResult.failed.length })}</strong>
        {deleteResult.skippedRunning.length > 0 && <><h3 className="warning-text">{t("library.skippedRunning")}</h3><ul>{deleteResult.skippedRunning.map(id => <li key={id}>{deleteVideos.find(video => video.id === id)?.filename || id}</li>)}</ul></>}
        {deleteResult.failed.length > 0 && <><h3 className="danger-text">{t("library.deleteFailures")}</h3><ul>{deleteResult.failed.map(([id, reason]) => <li key={id}><strong>{deleteVideos.find(video => video.id === id)?.filename || id}</strong><p>{sanitizeFrontendError(reason)}</p></li>)}</ul></>}
      </div>}
    </Modal>}
    {moveVideos && <Modal title={t("library.moveTo")} onClose={() => setMoveVideos(null)} busy={modalBusy} footer={<><button className="btn" disabled={modalBusy} onClick={() => setMoveVideos(null)}>{t("common.cancel")}</button><button className="btn btn-primary" disabled={modalBusy} onClick={() => void modalAction(async () => { await api.moveVideosToProject(moveVideos.map(video => video.id), moveTarget); const count = moveVideos.length; await Promise.all([refreshVideos(), refreshQueue()]); setMoveVideos(null); notify(t("library.moved", { count })); })}>{modalBusy ? <Spinner/> : <ArrowRightLeft size={14}/>} {t("library.moveTo")}</button></>}><ErrorNotice error={modalError}/><p className="text-muted">{t("library.selectedCount", { count: moveVideos.length })}</p><Field label={t("library.projects")}><select value={moveTarget} onChange={event => setMoveTarget(event.target.value)}>{!projects.some(project => project.id === "default") && <option value="default">{t("library.unassigned")}</option>}{projects.map(project => <option key={project.id} value={project.id}>{project.id === "default" ? t("library.unassigned") : project.name}</option>)}</select></Field></Modal>}
    {deleteProject && <Modal title={t("library.deleteProject", { name: deleteProject.name })} onClose={() => setDeleteProject(null)} busy={modalBusy} footer={<><button className="btn" disabled={modalBusy} onClick={() => setDeleteProject(null)}>{t("common.cancel")}</button><button className="btn btn-danger" disabled={modalBusy} onClick={() => void modalAction(async () => { await api.deleteProject(deleteProject.id, moveTarget); setScope({ kind: "all" }); await Promise.all([refreshVideos(), refreshQueue()]); setDeleteProject(null); notify(t("library.projectDeleted")); })}>{modalBusy && <Spinner/>}{t("common.delete")}</button></>}><ErrorNotice error={modalError}/><p className="text-muted">{t("library.deleteProjectHint")}</p><Field label={t("library.moveTo")}><select value={moveTarget} onChange={event => setMoveTarget(event.target.value)}>{!projects.some(project => project.id === "default") && <option value="default">{t("library.unassigned")}</option>}{projects.filter(project => project.id !== deleteProject.id).map(project => <option key={project.id} value={project.id}>{project.id === "default" ? t("library.unassigned") : project.name}</option>)}</select></Field></Modal>}
  </div>;
}
