import { useMemo } from "react";
import { CheckCircle2, ChevronUp, Film, Focus, Layers, ScanLine, WandSparkles } from "lucide-react";
import { api } from "../../api";
import { useI18n } from "../../i18n";
import { fmtClock, videoCost, videoTitle, videoTokens, type PipelineProgressEvent, type QueueTask, type VideoRecord } from "../../types";
import { SafeImage } from "../common/SafeImage";
import { StatusBadge } from "../common/UI";
import { sanitizeFrontendError } from "../common/frontendErrors";
import { stablePreview } from "./progress";

export function processingPhase(stage: string): number {
  if (/enrich|merge|complete|^done$/.test(stage)) return 4;
  if (/detail|segment/.test(stage)) return 3;
  if (/overview|sheet|compose/.test(stage)) return 2;
  return 1;
}
function previewUrl(path: string): string { return /^data:image\//i.test(path) ? path : api.assetUrl(path); }
function readableStream(stream: string): string {
  const match = stream.match(/"enriched[_S]summary"\s*:\s*"((?:\\.|[^"\\])*)/i)
    ?? stream.match(/"enrichedSummary"\s*:\s*"((?:\\.|[^"\\])*)/);
  if (!match) return stream;
  try { return JSON.parse(`"${match[1].replace(/\\$/, "")}"`) as string; }
  catch { return match[1].replace(/\\n/g, "\n").replace(/\\"/g, '"'); }
}
interface Props {
  task?: QueueTask; video?: VideoRecord; events: PipelineProgressEvent[];
  expanded: boolean; useLlmMerge: boolean; onCollapse: () => void;
}
export function ProcessingAnimStage({ task, video, events, expanded, useLlmMerge, onCollapse }: Props) {
  const { t } = useI18n();
  const latest = events.at(-1);
  const running = task?.status === "running";
  const stage = latest?.stage || task?.currentStage || "idle";
  const phase = stage === "done" && task?.taskKind === "extract" ? 1 : stage === "done" && task?.taskKind === "overview" ? 2 : processingPhase(stage);
  const frames = video?.extraction?.frames ?? [];
  const paths = useMemo(() => {
    if (frames.length) return frames.slice(0, 12).map(frame => stablePreview(frame.path)).filter(Boolean);
    return [...new Set(events.filter(event => processingPhase(event.stage) === 1).map(event => stablePreview(event.previewFramePath)).filter(Boolean))].slice(-12);
  }, [frames, events]);
  const detailEvents = events.filter(event => processingPhase(event.stage) === 3);
  const activeSegment = [...detailEvents].reverse().find(event => event.activeSegment)?.activeSegment;
  const segments = video?.overview?.detailSegments.filter(segment => segment.enabled) ?? [];
  const lastDetail = video?.detailResults.at(-1);
  const detail = activeSegment ? video?.detailResults.find(item => item.segmentId === activeSegment.id) : lastDetail;
  const segment = activeSegment ?? detail;
  const detailPath = stablePreview(detail?.contactSheets[0]) || [...detailEvents].reverse().map(event => stablePreview(event.previewFramePath)).find(Boolean) || "";
  const sheetPath = stablePreview(video?.extraction?.contactSheets[0]);
  const stream = useMemo(() => events.filter(event => processingPhase(event.stage) === 4).map(event => event.streamChunk ?? "").join(""), [events]);
  const summary = sanitizeFrontendError((running && phase === 4 && stream ? readableStream(stream) : video?.enriched?.enrichedSummary) || readableStream(stream));
  const tags = video?.enriched?.mergedTags ?? [];
  const complete = [!!frames.length, !!video?.overview, !!video?.detailResults.length || (phase === 4 && !!video?.overview && segments.length === 0), !!video?.enriched];
  const stateOf = (index: number): "pending" | "active" | "done" => {
    if (running && phase === index + 1) return "active";
    const finished = complete[index] || events.some(event => processingPhase(event.stage) === index + 1 && event.progress >= 1 && event.level !== "error");
    return finished ? "done" : "pending";
  };
  if (!expanded || !task) return <section className="pipeline-ready" aria-label={t("anim.title")}><CheckCircle2 size={17}/><strong>{t("anim.engineReady")}</strong><span>{t("anim.readyHint")}</span></section>;
  const metrics = [
    t("anim.framesSelected", { count: frames.length || paths.length }),
    t("anim.sheetsReady", { count: video?.extraction?.contactSheets.length ?? 0 }),
    t("anim.segmentsReady", { count: video?.detailResults.length ?? 0, total: segments.length }),
    t("anim.profileChars", { count: [...(video?.enriched?.enrichedSummary || summary)].length }),
  ];
  const keys = ["scan", "sheet", "focus", "merge"];
  const icons = [ScanLine, Layers, Focus, WandSparkles];
  const segmentIndex = segment ? segments.findIndex(item => item.id === (activeSegment?.id ?? detail?.segmentId)) : -1;
  return <section className="anim-stage pipeline-inspector" aria-label={t("anim.title")}>
    <div className="anim-heading"><div><div className="anim-heading-title">{running ? <span className="pulse-dot"/> : <Film size={17}/>}<h2>{video ? videoTitle(video) : task.videoId}</h2><StatusBadge status={task.status}/><span className="badge badge-muted">{t("anim.phase", { stage: phase })}</span></div><p>{sanitizeFrontendError(latest?.message || task.lastStatusNote || t("anim.waiting"))}</p></div><button className="icon-btn" aria-label={t("common.collapse")} onClick={onCollapse}><ChevronUp size={17}/></button></div>
    <div className="pipeline-grid">{keys.map((key, index) => {
      const state = stateOf(index);
      const Icon = icons[index];
      return <article key={key} className={`pipeline-card ${state}`}>
        <div className="pipeline-card-heading"><strong>{index + 1}. {t(`anim.${key}`)}</strong><span className={`pipeline-state ${state}`}>{state === "done" && <CheckCircle2 size={12}/>} {t(`anim.state.${state}`)}</span></div>
        {state === "pending" ? <div className="pipeline-pending"><Icon size={34} strokeWidth={1.3}/><p>{t(index === 2 ? "anim.waitFocus" : index === 3 ? useLlmMerge ? "anim.mergeLlm" : "anim.mergeFree" : `anim.${key}Hint`)}</p></div> : <>
          {index === 0 && <div className="pipeline-frame-grid">{paths.length ? paths.slice(0, 8).map((path, number) => <div className="pipeline-frame" key={`${number}-${path}`}><SafeImage src={previewUrl(path)} alt={t("anim.framePreview", { count: number + 1 })} fallback={<Film size={19}/>}/></div>) : <div className="pipeline-pending"><ScanLine size={34}/><p>{t("anim.waitFrames")}</p></div>}{state === "active" && <div className="pipeline-scan-beam"/>}</div>}
          {index === 1 && <div className="pipeline-sheet"><SafeImage src={sheetPath ? previewUrl(sheetPath) : ""} alt={t("anim.sheet")} fallback={<div className="pipeline-pending"><Layers size={34}/><p>{t("anim.waitSheets")}</p></div>}/></div>}
          {index === 2 && <div className="pipeline-detail"><div className="pipeline-detail-preview"><SafeImage src={detailPath ? previewUrl(detailPath) : ""} alt={segment?.label || t("anim.focus")} fallback={<div className="pipeline-pending"><Focus size={34}/><p>{t("anim.waitDetailImage")}</p></div>}/>{segment && <span className="pipeline-range mono">{fmtClock(segment.startSec)} – {fmtClock(segment.endSec)}</span>}</div><div className="pipeline-segment"><span>{segment?.label || t("anim.noDetailNeeded")}</span>{segmentIndex >= 0 && <small>{t("anim.segmentProgress", { current: segmentIndex + 1, total: segments.length })}</small>}</div></div>}
          {index === 3 && <div className={`pipeline-output ${state === "active" ? "streaming" : ""}`}><p className={state === "done" ? "pipeline-summary" : "pipeline-stream"}>{summary || t("anim.waitMerge")}{state === "active" && <span className="stream-caret" aria-hidden="true"/>}</p>{state === "done" && <div className="tag-row">{tags.slice(0, 5).map(tag => <span className="tag-pill" key={tag}>#{tag}</span>)}</div>}</div>}
        </>}
        <div className="pipeline-metrics">{state !== "pending" ? metrics[index] : t(index === 3 ? useLlmMerge ? "anim.mergeLlm" : "anim.mergeFree" : `anim.${key}Hint`)}</div>
        {index === 3 && state === "done" && video && <small className="pipeline-usage mono">{t("anim.actualUsage", { tokens: videoTokens(video).toLocaleString(), cost: videoCost(video).toFixed(3) })}</small>}
      </article>;
    })}</div>
    <div className="anim-bottom-line"><ScanLine size={12}/><span>{t("queue.live")}</span>{latest && <time className="mono">{new Date(latest.timestamp).toLocaleTimeString()}</time>}</div>
  </section>;
}
