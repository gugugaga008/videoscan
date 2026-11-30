import { useMemo, useState } from "react";
import { ArrowDown, ArrowUp, ArrowUpToLine, ChevronDown, ChevronRight, Cpu, GripVertical, Pause, Play, RotateCcw, Trash2, X, Zap } from "lucide-react";
import { api } from "../../api";
import { useI18n } from "../../i18n";
import { fmtClock, videoTitle, type AppSettings, type PipelineProgressEvent, type ProjectSummary, type ProviderConfig, type QueueSnapshot, type QueueTask, type ReorderDirection, type VideoRecord } from "../../types";
import { EmptyState, ErrorNotice, ProgressBar, Spinner, StatusBadge, errorText } from "../common/UI";
import { estimateAnalysis } from "../settings/estimate";
import { ProcessingAnimStage } from "./ProcessingAnimStage";

export function TaskQueueView({ snapshot, videos, projects, settings, providers, events, demoToken, onRefresh, onNotify }: { snapshot: QueueSnapshot; videos: VideoRecord[]; projects: ProjectSummary[]; settings: AppSettings; providers: ProviderConfig[]; events: PipelineProgressEvent[]; demoToken: number; onRefresh: () => Promise<void>; onNotify: (message: string) => void }) {
  const { t } = useI18n();
  const [filter, setFilter] = useState("all");
  const [focus, setFocus] = useState<string | null>(null);
  const [busy, setBusy] = useState<Set<string>>(new Set());
  const [batchBusy, setBatchBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [logsOpen, setLogsOpen] = useState(false);
  const tasks = useMemo(() => [...snapshot.tasks].sort((a, b) => a.position - b.position || a.createdAt.localeCompare(b.createdAt)), [snapshot.tasks]);
  const running = tasks.filter(task => task.status === "running");
  const focused = tasks.find(task => task.id === focus) ?? running[0];
  const focusedVideo = videos.find(video => video.id === focused?.videoId);
  const focusedEvents = useMemo(() => events.filter(event => focused && event.videoId === focused.videoId && (!event.taskId || event.taskId === focused.id)), [events, focused]);
  const historyStatus = ["completed", "cancelled", "failed"];
  const visible = tasks.filter(task => filter === "all" || (filter === "active" ? !historyStatus.includes(task.status) : historyStatus.includes(task.status)));
  const waiting = tasks.filter(task => task.status === "queued");
  const estimates = useMemo(() => tasks.filter(task => ["queued", "running"].includes(task.status)).map(task => {
    const video = videos.find(item => item.id === task.videoId);
    const estimate = estimateAnalysis(video?.meta?.duration ?? 60, settings, providers);
    const ratio = Math.max(0, 1 - task.progress);
    return { tokens: estimate.tokens * ratio, cost: estimate.cost * ratio, seconds: estimate.seconds * ratio };
  }).reduce((sum, value) => ({ tokens: sum.tokens + value.tokens, cost: sum.cost + value.cost, seconds: sum.seconds + value.seconds }), { tokens: 0, cost: 0, seconds: 0 }), [tasks, videos, settings, providers]);
  const execute = async (id: string, action: () => Promise<unknown>) => {
    if (busy.has(id)) return;
    setBusy(previous => new Set(previous).add(id)); setError(null);
    try { await action(); await onRefresh(); } catch (e) { setError(errorText(e)); } finally { setBusy(previous => { const next = new Set(previous); next.delete(id); return next; }); }
  };
  const batch = async (items: QueueTask[], action: (id: string) => Promise<unknown>) => {
    setBatchBusy(true); setError(null);
    try { const results = await Promise.allSettled(items.map(item => action(item.id))); await onRefresh(); const failures = results.filter(result => result.status === "rejected") as PromiseRejectedResult[]; if (failures.length) setError(failures.map(result => errorText(result.reason)).join(" · ")); }
    finally { setBatchBusy(false); }
  };
  const reorder = (task: QueueTask, direction: ReorderDirection) => { void execute(task.id, () => api.reorderQueueTask(task.id, direction)); };
  const taskLabel = (task: QueueTask) => { const key = `queue.${task.currentStage}`; return t(key) === key ? task.currentStage : t(key); };
  return <section className="main-view"><header className="page-topbar"><div><h1><Zap size={19}/>{t("queue.title")}</h1><p>{t("queue.subtitle")}</p></div><div className="actions"><button className="btn btn-sm" disabled={batchBusy || !tasks.some(task => ["running", "queued"].includes(task.status))} onClick={() => void batch(tasks.filter(task => ["running", "queued"].includes(task.status)), api.pauseQueueTask)}><Pause size={13}/>{t("queue.pauseAll")}</button><button className="btn btn-sm" disabled={batchBusy || !tasks.some(task => task.status === "paused")} onClick={() => void batch(tasks.filter(task => task.status === "paused"), api.resumeQueueTask)}><Play size={13}/>{t("queue.resumeAll")}</button><button className="btn btn-sm btn-soft" disabled={batchBusy || !tasks.some(task => task.status === "failed")} onClick={() => void batch(tasks.filter(task => task.status === "failed"), api.retryQueueTask)}><RotateCcw size={13}/>{t("queue.retryFailed")}</button></div></header>
    <div className="scroll-pane"><ErrorNotice error={error} onRetry={() => void onRefresh()}/><div className="slots-grid">{[{ title: "queue.extractSlots", running: snapshot.extractRunning, limit: snapshot.extractLimit, icon: Cpu }, { title: "queue.vlmSlots", running: snapshot.vlmRunning, limit: snapshot.vlmLimit, icon: Zap }].map(({ title, running: count, limit, icon: Icon }) => <div className="slot-card" key={title}><div className="slot-card-heading"><span><Icon size={15}/>{t(title)}</span><strong className="mono accent-text">{t("queue.running", { running: count, limit })}</strong></div><div className="slot-pills">{Array.from({ length: Math.max(1, limit) }, (_, index) => <span key={index} className={`slot-pill ${index < count ? "busy" : ""}`}/>)}</div></div>)}<div className="slot-card"><div className="slot-card-heading"><span>{t("queue.estimate")}</span><strong className="mono success-text">{t("queue.estimatedCost", { tokens: Math.ceil(estimates.tokens).toLocaleString(), cost: estimates.cost.toFixed(3) })}</strong></div><div className="small text-muted" title={t("queue.estimateHint")}>{t("queue.eta", { time: fmtClock(estimates.seconds / Math.max(1, snapshot.vlmLimit)) })}</div></div></div>
      <ProcessingAnimStage task={focused} video={focusedVideo} events={focusedEvents} demoToken={demoToken}/>
      <section className="card queue-list-card"><div className="card-hd"><div><h2 className="card-title">{t("queue.tasks")}<span className="badge badge-muted">{tasks.length}</span>{batchBusy && <Spinner size={14}/>}</h2><p className="card-sub">{t("queue.orderHint")}</p></div><button className="btn btn-sm" disabled={batchBusy || !tasks.some(task => ["completed", "cancelled"].includes(task.status))} onClick={() => void execute("clear", async () => { const count = await api.clearCompletedTasks(); onNotify(t("queue.cleared", { count })); })}><Trash2 size={13}/>{t("queue.clearCompleted")}</button></div><div className="queue-filter mode-tabs">{["all", "active", "history"].map(key => <button key={key} className={`mode-tab ${filter === key ? "active" : ""}`} onClick={() => setFilter(key)}>{t(`queue.${key}`)}</button>)}</div>
        {visible.map(task => { const video = videos.find(item => item.id === task.videoId); const project = projects.find(item => item.id === task.projectId); const index = waiting.findIndex(item => item.id === task.id); const loading = busy.has(task.id); return <div key={task.id} className={`q-item ${focused?.id === task.id ? "focused" : ""}`}><button className="q-rank" title={t("queue.focus")} onClick={() => setFocus(task.id)}><GripVertical size={15}/><span className="mono">#{tasks.indexOf(task) + 1}</span></button><button className="q-task-info" onClick={() => setFocus(task.id)}><strong title={video?.filePath}>{video ? videoTitle(video) : task.videoId}</strong><small>{project?.name} · {taskLabel(task)}</small>{task.errorMessage && <small className="danger-text">{task.errorMessage}</small>}</button><div className="q-progress"><ProgressBar value={task.progress * 100} label={t("queue.progress")}/><div className="mono small text-dim">{Math.round(task.progress * 100)}%{task.retryCount > 0 ? ` · ${t("queue.retryCount", { count: task.retryCount })}` : ""}</div></div><StatusBadge status={task.status}/><div className="q-actions">{loading ? <Spinner/> : <>
          {task.status === "queued" && <><button className="icon-btn" disabled={index <= 0 || batchBusy} title={t("queue.up")} onClick={() => reorder(task, "up")}><ArrowUp size={15}/></button><button className="icon-btn" disabled={index < 0 || index >= waiting.length - 1 || batchBusy} title={t("queue.down")} onClick={() => reorder(task, "down")}><ArrowDown size={15}/></button><button className="icon-btn" disabled={index <= 0 || batchBusy} title={t("queue.top")} onClick={() => reorder(task, "top")}><ArrowUpToLine size={15}/></button></>}
          {["running", "queued"].includes(task.status) && <button className="icon-btn" title={t("queue.pause")} onClick={() => void execute(task.id, () => api.pauseQueueTask(task.id))}><Pause size={15}/></button>}
          {task.status === "paused" && <button className="btn btn-sm btn-soft" onClick={() => void execute(task.id, () => api.resumeQueueTask(task.id))}><Play size={13}/>{t("queue.resume")}</button>}
          {["failed", "cancelled"].includes(task.status) && <button className="btn btn-sm btn-soft" title={t("queue.retryHint")} onClick={() => void execute(task.id, () => api.retryQueueTask(task.id))}><RotateCcw size={13}/>{t("queue.retry")}</button>}
          {["running", "queued", "paused"].includes(task.status) && <button className="icon-btn danger-text" title={t("queue.cancel")} onClick={() => void execute(task.id, () => api.cancelQueueTask(task.id))}><X size={15}/></button>}
        </>}</div></div>; })}
        {!visible.length && <EmptyState compact icon={Zap} title={t("queue.emptyTitle")} description={t("queue.emptyHint")}/>}
      </section>
      <section className="card event-log-card"><button className="event-log-toggle" onClick={() => setLogsOpen(value => !value)}>{logsOpen ? <ChevronDown size={15}/> : <ChevronRight size={15}/>}<strong>{t("queue.eventLog")}</strong><span className="badge badge-muted">{focusedEvents.length}</span></button>{logsOpen && <div className="event-log" aria-live="polite">{focusedEvents.length ? focusedEvents.slice(-50).reverse().map((event, index) => <div className={`event-log-line ${event.level}`} key={`${event.timestamp}-${index}`}><time className="mono">{new Date(event.timestamp).toLocaleTimeString()}</time><span className="mono">{event.stage}</span><span>{event.message}</span></div>) : <p className="text-muted">{t("queue.noEvents")}</p>}</div>}</section>
    </div></section>;
}
