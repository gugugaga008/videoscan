import { lazy, Suspense, useEffect, useMemo, useRef, useState } from "react";
import { AlertCircle, AlertTriangle, ArrowDown, ArrowUp, ArrowUpToLine, ChevronDown, ChevronRight, Moon, Cpu, Film, Pause, Play, RotateCcw, Trash2, X, Zap } from "lucide-react";
import { api } from "../../api";
import { useI18n } from "../../i18n";
import { fmtClock, videoTitle, type SchedulerStatus, type AppSettings, type PipelineProgressEvent, type ProjectSummary, type ProviderConfig, type QueueSnapshot, type QueueTask, type ReorderDirection, type VideoRecord } from "../../types";
import { EmptyState, ErrorNotice, ProgressBar, Spinner, StatusBadge } from "../common/UI";
import { SafeImage } from "../common/SafeImage";
import { frontendErrorText, sanitizeFrontendError } from "../common/frontendErrors";
import { estimateAnalysis } from "../settings/estimate";
import { ProcessingAnimStage } from "./ProcessingAnimStage";
import { QueueErrorDetails } from "./QueueErrorDetails";
import { belongsToTask, stablePreview } from "./progress";
const ScheduledAnalysisView=lazy(()=>import("./ScheduledAnalysisView").then(module=>({default:module.ScheduledAnalysisView})));
import { SchedulerPill } from "./SchedulerPill";
import { scheduleMessages } from "./scheduleMessages";
import { diagnoseTaskError, retrySecondsRemaining, taskErrorSummary, taskRetryState, type RetryState } from "./taskErrors";

interface Props {
  snapshot: QueueSnapshot; videos: VideoRecord[]; projects: ProjectSummary[];
  settings: AppSettings; providers: ProviderConfig[]; events: PipelineProgressEvent[];
  navigationTarget?:string;scheduler:SchedulerStatus|null;onSchedulerRefresh:()=>Promise<void>;onSaveSettings:(settings:AppSettings)=>Promise<void>;
  onRefresh: () => Promise<void>; onNotify: (message: string) => void; onNavigate: (target: string) => void;
}
export function TaskQueueView({ navigationTarget,scheduler,onSchedulerRefresh,onSaveSettings, snapshot, videos, projects, settings, providers, events, onRefresh, onNotify, onNavigate }: Props) {
  const { t } = useI18n(scheduleMessages);
  const [mode,setMode]=useState<"live"|"schedule">("live");
  useEffect(()=>{const target=navigationTarget?.split(/[?:]/)[1];if(target==="schedule"||target==="live")setMode(target);},[navigationTarget]);
  const [filter, setFilter] = useState("all");
  const [focus, setFocus] = useState<string | null>(null);
  const [collapsedFocus, setCollapsedFocus] = useState<string | null>(null);
  const [busy, setBusy] = useState<Set<string>>(new Set());
  const busyRef = useRef(new Set<string>());
  const [batchBusy, setBatchBusy] = useState(false);
  const batchRef = useRef(false);
  const [error, setError] = useState<string | null>(null);
  const [logsOpen, setLogsOpen] = useState(false);
  const [errorTaskId, setErrorTaskId] = useState<string | null>(null);
  const tasks = useMemo(() => [...snapshot.tasks].sort((a, b) => a.position - b.position || a.createdAt.localeCompare(b.createdAt)), [snapshot.tasks]);
  const videoMap = useMemo(() => new Map(videos.map(video => [video.id, video])), [videos]);
  const projectMap = useMemo(() => new Map(projects.map(project => [project.id, project])), [projects]);
  const taskEvents = useMemo(() => {
    const result = new Map<string, PipelineProgressEvent[]>();
    tasks.forEach(task => result.set(task.id, events.filter(event => belongsToTask(event, task))));
    return result;
  }, [events, tasks]);
  const focused = tasks.find(task => task.id === focus) ?? tasks.find(task => task.status === "running");
  const expanded = !!focused && collapsedFocus !== focused.id && (focused.status === "running" || focused.id === focus);
  const focusedEvents = focused ? taskEvents.get(focused.id) ?? [] : [];
  const historyStatus = ["completed", "cancelled", "failed"];
  const visible = tasks.filter(task => filter === "all" || (filter === "active" ? !historyStatus.includes(task.status) : historyStatus.includes(task.status)));
  const waiting = tasks.filter(task => task.status === "queued");
  const errorTask = tasks.find(task => task.id === errorTaskId);
  const estimates = useMemo(() => tasks.filter(task => ["queued", "running"].includes(task.status)).map(task => {
    const video = videoMap.get(task.videoId);
    const estimate = estimateAnalysis(video?.meta?.duration ?? 60, settings, providers);
    const ratio = Math.max(0, 1 - task.progress);
    return { tokens: estimate.tokens * ratio, cost: estimate.cost * ratio, seconds: estimate.seconds * ratio };
  }).reduce((sum, value) => ({ tokens: sum.tokens + value.tokens, cost: sum.cost + value.cost, seconds: sum.seconds + value.seconds }), { tokens: 0, cost: 0, seconds: 0 }), [tasks, videoMap, settings, providers]);
  const execute = async (id: string, action: () => Promise<unknown>): Promise<boolean> => {
    if (busyRef.current.has(id) || batchRef.current) return false;
    busyRef.current.add(id); setBusy(new Set(busyRef.current)); setError(null);
    try { await action(); await onRefresh(); return true; }
    catch (failure) { setError(frontendErrorText(failure)); return false; }
    finally { busyRef.current.delete(id); setBusy(new Set(busyRef.current)); }
  };
  const batch = async (items: QueueTask[], action: (id: string) => Promise<unknown>) => {
    if (batchRef.current || busyRef.current.size) return;
    batchRef.current = true; setBatchBusy(true); setError(null);
    try {
      const results = await Promise.allSettled(items.map(item => action(item.id)));
      const failures = results.flatMap((result, index) => result.status === "rejected" ? [`${videoMap.get(items[index].videoId)?.filename || items[index].videoId}: ${frontendErrorText(result.reason)}`] : []);
      try { await onRefresh(); } catch (failure) { failures.push(frontendErrorText(failure)); }
      if (failures.length) setError(failures.join("\n"));
    } finally { batchRef.current = false; setBatchBusy(false); }
  };
  const reorder = (task: QueueTask, direction: ReorderDirection) => { void execute(task.id, () => api.reorderQueueTask(task.id, direction)); };
  const taskLabel = (task: QueueTask) => {
    const key = `queue.${task.currentStage}`;
    return t(key) === key ? task.currentStage : t(key);
  };
  const focusTask = (id: string) => { setFocus(id); setCollapsedFocus(null); };
  const statusSummary = t("queue.summary", {
    running: tasks.filter(task => task.status === "running").length,
    queued: tasks.filter(task => task.status === "queued").length,
    done: tasks.filter(task => task.status === "completed").length,
    failed: tasks.filter(task => task.status === "failed").length,
  });
  return <section className="main-view task-queue-view">
    <header className="page-topbar"><div className="queue-container queue-topbar"><div><h1><Zap size={19}/>{t("queue.title")}</h1><p>{statusSummary} · {t("queue.subtitle")}</p></div><div className="actions">{mode==="live"&&<>
      <button className="btn btn-sm" disabled={batchBusy || !!busy.size || !tasks.some(task => ["running", "queued"].includes(task.status))} onClick={() => void batch(tasks.filter(task => ["running", "queued"].includes(task.status)), api.pauseQueueTask)}><Pause size={13}/>{t("queue.pauseAll")}</button>
      <button className="btn btn-sm" disabled={batchBusy || !!busy.size || !tasks.some(task => task.status === "paused")} onClick={() => void batch(tasks.filter(task => task.status === "paused"), api.resumeQueueTask)}><Play size={13}/>{t("queue.resumeAll")}</button>
      <button className="btn btn-sm btn-soft" disabled={batchBusy || !!busy.size || !tasks.some(task => task.status === "failed")} onClick={() => void batch(tasks.filter(task => task.status === "failed"), api.retryQueueTask)}><RotateCcw size={13}/>{t("queue.retryFailed")}</button>
    </>}</div></div></header>
    <div className="queue-secondary-nav queue-container"><div className="mode-tabs">{(["live","schedule"] as const).map(tab=><button className={`mode-tab ${mode===tab?"active":""}`} key={tab} onClick={()=>{setMode(tab);onNavigate(`queue:${tab}`);}}>{tab==="live"?<Zap size={14}/>:<Moon size={14}/>} {t(tab==="live"?"schedule.realtime":"schedule.title")}</button>)}</div><SchedulerPill status={scheduler} onClick={()=>{setMode("schedule");onNavigate("queue:schedule");}}/></div>
    {mode==="live"?<><div className="scroll-pane"><div className="queue-container">
      <ErrorNotice error={error} onRetry={() => { void onRefresh().then(() => setError(null)).catch(failure => setError(frontendErrorText(failure))); }}/>
      <div className="slots-grid">{[{ title: "queue.extractSlots", running: snapshot.extractRunning, limit: snapshot.extractLimit, icon: Cpu }, { title: "queue.vlmSlots", running: snapshot.vlmRunning, limit: snapshot.vlmLimit, icon: Zap }].map(({ title, running: count, limit, icon: Icon }) => <div className="slot-card" key={title}><div className="slot-card-heading"><span><Icon size={15}/>{t(title)}</span><strong className="mono accent-text">{t("queue.running", { running: count, limit })}</strong></div><div className="slot-pills">{Array.from({ length: Math.max(1, limit) }, (_, index) => <span key={index} className={`slot-pill ${index < count ? "busy" : ""}`}/>)}</div></div>)}
        <div className="slot-card"><div className="slot-card-heading"><span>{t("queue.estimate")}</span><strong className="mono success-text">{t("queue.estimatedCost", { tokens: Math.ceil(estimates.tokens).toLocaleString(), cost: estimates.cost.toFixed(3) })}</strong></div><div className="small text-muted" title={t("queue.estimateHint")}>{t("queue.eta", { time: fmtClock(estimates.seconds / Math.max(1, snapshot.vlmLimit)) })}</div></div>
      </div>
      <ProcessingAnimStage task={focused} video={focused ? videoMap.get(focused.videoId) : undefined} events={focusedEvents} expanded={expanded} useLlmMerge={settings.modelRouting.useLlmMerge} onCollapse={() => { setCollapsedFocus(focused?.id ?? null); setFocus(null); }}/>
      <section className="card queue-list-card"><div className="card-hd"><div><h2 className="card-title">{t("queue.tasks")}<span className="badge badge-muted">{tasks.length}</span>{batchBusy && <Spinner size={14}/>}</h2><p className="card-sub">{t("queue.orderHint")}</p></div><button className="btn btn-sm" disabled={batchBusy || busy.has("clear") || !tasks.some(task => ["completed", "cancelled"].includes(task.status))} onClick={() => void execute("clear", async () => { const count = await api.clearCompletedTasks(); onNotify(t("queue.cleared", { count })); })}><Trash2 size={13}/>{t("queue.clearCompleted")}</button></div>
        <div className="queue-filter mode-tabs">{["all", "active", "history"].map(key => <button key={key} className={`mode-tab ${filter === key ? "active" : ""}`} onClick={() => setFilter(key)}>{t(`queue.${key}`)}</button>)}</div>
        <div className="queue-rows">{visible.map(task => {
          const video = videoMap.get(task.videoId);
          const project = projectMap.get(task.projectId);
          const index = waiting.findIndex(item => item.id === task.id);
          const loading = busy.has(task.id);
          const retry = taskRetryState(task, taskEvents.get(task.id) ?? []);
          const failed = task.status === "failed";
          const message = task.errorMessage || (failed ? task.lastStatusNote || t("queue.noErrorReason") : "");
          const diagnosis = diagnoseTaskError(message || retry?.message || "", task.errorCategory);
          const thumbnail = stablePreview(video?.coverPath) || stablePreview(video?.extraction?.coverPath) || stablePreview(video?.extraction?.frames[0]?.path);
          return <article key={task.id} className={`q-item ${focused?.id === task.id && expanded ? "focused" : ""} ${failed ? "has-error" : retry ? "has-retry" : ""}`}>
            <button className="q-rank" title={t("queue.focus")} aria-label={t("queue.focusVideo", { name: video ? videoTitle(video) : task.videoId })} onClick={() => focusTask(task.id)}><span className="mono">#{tasks.indexOf(task) + 1}</span><ChevronRight size={14}/></button>
            <button className="q-thumbnail" onClick={() => focusTask(task.id)} aria-label={t("queue.focus")}><SafeImage src={thumbnail ? api.assetUrl(thumbnail) : ""} alt={video ? videoTitle(video) : task.videoId} loading="lazy" fallback={<Film size={24} strokeWidth={1.4}/>}/></button>
            <button className="q-task-info" onClick={() => focusTask(task.id)}><strong title={video?.filePath}>{video ? videoTitle(video) : task.videoId}</strong><small>{project?.id === "default" ? t("library.unassigned") : project?.name || t("library.unassigned")} · {taskLabel(task)}</small></button>
            <div className="q-progress"><ProgressBar value={task.progress * 100} label={t("queue.progress")}/><div className="mono small text-dim">{Math.round(task.progress * 100)}%{task.retryCount > 0 ? ` · ${t("queue.retryCount", { count: task.retryCount })}` : ""}</div></div>
            <StatusBadge status={task.status}/>
            <div className="q-actions">{loading ? <Spinner/> : <>
              {task.status === "queued" && <><button className="icon-btn" disabled={index <= 0 || batchBusy} title={t("queue.up")} aria-label={t("queue.up")} onClick={() => reorder(task, "up")}><ArrowUp size={15}/></button><button className="icon-btn" disabled={index < 0 || index >= waiting.length - 1 || batchBusy} title={t("queue.down")} aria-label={t("queue.down")} onClick={() => reorder(task, "down")}><ArrowDown size={15}/></button><button className="icon-btn" disabled={index <= 0 || batchBusy} title={t("queue.top")} aria-label={t("queue.top")} onClick={() => reorder(task, "top")}><ArrowUpToLine size={15}/></button></>}
              {["running", "queued"].includes(task.status) && <button className="icon-btn" disabled={batchBusy} title={t("queue.pause")} aria-label={t("queue.pause")} onClick={() => void execute(task.id, () => api.pauseQueueTask(task.id))}><Pause size={15}/></button>}
              {task.status === "paused" && <button className="btn btn-sm btn-soft" disabled={batchBusy} onClick={() => void execute(task.id, () => api.resumeQueueTask(task.id))}><Play size={13}/>{t("queue.resume")}</button>}
              {["failed", "cancelled"].includes(task.status) && <button className="btn btn-sm btn-soft" disabled={batchBusy} title={t("queue.retryHint")} onClick={() => void execute(task.id, () => api.retryQueueTask(task.id))}><RotateCcw size={13}/>{t("queue.retry")}</button>}
              {["running", "queued", "paused"].includes(task.status) && <button className="icon-btn danger-text" disabled={batchBusy} title={t("queue.cancel")} aria-label={t("queue.cancel")} onClick={() => void execute(task.id, () => api.cancelQueueTask(task.id))}><X size={15}/></button>}
            </>}</div>
            {(failed || retry) && <div className={`q-item-alert ${failed ? "error-banner" : "retry-banner"}`} role={failed ? "alert" : "status"}>
              {failed ? <AlertCircle size={17}/> : <AlertTriangle size={17}/>}
              <span className={`badge badge-${failed ? "danger" : "warn"}`}>{t(diagnosis.titleKey)}</span>
              <div className="q-alert-reason"><span>{taskErrorSummary(message || retry?.message || "")}</span>{retry && <RetryCountdown retry={retry}/>}</div>
              <button className="btn btn-sm" onClick={() => setErrorTaskId(task.id)}>{t("queue.viewErrorDetails")}</button>
              {failed && <button className="btn btn-sm btn-danger" disabled={loading || batchBusy} onClick={() => void execute(task.id, () => api.retryQueueTask(task.id))}><RotateCcw size={13}/>{t("common.retry")}</button>}
            </div>}
          </article>;
        })}</div>
        {!visible.length && <EmptyState compact icon={Zap} title={t("queue.emptyTitle")} description={t("queue.emptyHint")}/>}
      </section>
      <section className="card event-log-card"><button className="event-log-toggle" aria-expanded={logsOpen} onClick={() => setLogsOpen(value => !value)}>{logsOpen ? <ChevronDown size={15}/> : <ChevronRight size={15}/>}<strong>{t("queue.eventLog")}</strong><span className="badge badge-muted">{focusedEvents.length}</span></button>{logsOpen && <div className="event-log">{focusedEvents.length ? focusedEvents.slice(-50).reverse().map((event, index) => <div className={`event-log-line ${event.level}`} key={`${event.timestamp}-${index}`}><time className="mono">{new Date(event.timestamp).toLocaleTimeString()}</time><span className="mono">{event.stage}</span><span>{sanitizeFrontendError(event.message)}</span></div>) : <p className="text-muted">{t("queue.noEvents")}</p>}</div>}</section>
    </div></div>
    {errorTask && <QueueErrorDetails key={errorTask.id} task={errorTask} video={videoMap.get(errorTask.videoId)} settings={settings} providers={providers} events={taskEvents.get(errorTask.id) ?? []} busy={busy.has(errorTask.id) || batchBusy} onRetry={() => { void execute(errorTask.id, () => api.retryQueueTask(errorTask.id)).then(ok => { if (ok) setErrorTaskId(null); }); }} onClose={() => setErrorTaskId(null)} onNavigate={onNavigate} onNotify={onNotify}/>}
    </>:<Suspense fallback={<div className="schedule-loading"><Spinner/>{t("common.loading")}</div>}><ScheduledAnalysisView status={scheduler} settings={settings} projects={projects} providers={providers} onRefresh={onSchedulerRefresh} onSaveSettings={onSaveSettings} onNavigate={onNavigate} onNotify={onNotify}/></Suspense>}
  </section>;
}
function RetryCountdown({ retry }: { retry: RetryState }) {
  const { t } = useI18n();
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    setNow(Date.now());
    if (!retry.until || retry.until <= Date.now()) return;
    const timer = window.setInterval(() => { const current = Date.now(); setNow(current); if (current >= retry.until!) clearInterval(timer); }, 1000);
    return () => clearInterval(timer);
  }, [retry.until]);
  const seconds = retrySecondsRemaining(retry, now);
  return <strong className="retry-countdown mono">{seconds === null ? t("queue.retryWaiting") : seconds > 0 ? t("queue.retryCountdown", { seconds, attempt: retry.attempt }) : t("queue.retryResuming")}</strong>;
}
