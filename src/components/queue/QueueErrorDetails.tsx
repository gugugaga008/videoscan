import { useEffect, useState } from "react";
import { api } from "../../api";
import { ArrowUpRight, Copy, RotateCcw } from "lucide-react";
import { useI18n } from "../../i18n";
import { videoTitle, type ErrorLogItem, type AppSettings, type PipelineProgressEvent, type ProviderConfig, type QueueTask, type VideoRecord } from "../../types";
import { Modal } from "../common/Modal";
import { Spinner } from "../common/UI";
import { frontendErrorText, sanitizeFrontendError } from "../common/frontendErrors";
import { processingPhase } from "./ProcessingAnimStage";
import { diagnoseTaskError } from "./taskErrors";

interface Props {
  task: QueueTask; video?: VideoRecord; settings: AppSettings; providers: ProviderConfig[];
  events: PipelineProgressEvent[]; busy: boolean; onRetry: () => void;
  onClose: () => void; onNavigate: (target: string) => void; onNotify: (message: string) => void;
}
export function QueueErrorDetails({ task, video, settings, providers, events, busy, onRetry, onClose, onNavigate, onNotify }: Props) {
  const { t,language } = useI18n();
  const [copyError, setCopyError] = useState("");
  const [record,setRecord]=useState<ErrorLogItem|null>(null),[loadError,setLoadError]=useState("");
  useEffect(()=>{let disposed=false;setRecord(null);setLoadError("");if(task.errorId)void api.getError(task.errorId).then(item=>{if(!disposed)setRecord(item);}).catch(error=>{if(!disposed)setLoadError(frontendErrorText(error));});return()=>{disposed=true;};},[task.errorId]);
  const latestError = [...events].reverse().find(event => event.level === "error");
  const stage = record?.stage || latestError?.stage || task.currentStage;
  const raw = sanitizeFrontendError(record?.rawError || task.errorMessage || latestError?.message || task.lastStatusNote || t("queue.noErrorReason"));
  const diagnosis = diagnoseTaskError(raw, task.errorCategory);
  const route = processingPhase(stage) === 4 ? settings.modelRouting.merge : processingPhase(stage) === 3 ? settings.modelRouting.detail : settings.modelRouting.overview;
  const provider = providers.find(item => item.id === route.providerId);
  const currentRoute = !record && processingPhase(stage) > 1;
  const providerName = record?.providerName || (currentRoute ? provider?.name : null) || t("queue.notApplicable");
  const modelName = record?.modelName || (currentRoute ? route.model : null) || t("queue.notApplicable");
  const actionTarget = record?.actionTarget || diagnosis.actionTarget;
  const suggestion = (language==="zh-CN"?record?.suggestedFix:null) || t(diagnosis.suggestionKey);
  const httpStatus = record?.httpStatus || diagnosis.httpStatus;
  const navigate = (target: string) => { onClose(); onNavigate(target); };
  const copy = async () => {
    const content = [
      `VideoScan · ${t("queue.errorDetails")}`, `${t("queue.video")}: ${video ? videoTitle(video) : task.videoId}`,
      `${t("queue.taskId")}: ${task.id}`, `${t("queue.errorId")}: ${task.errorId || t("common.none")}`,
      `${t("queue.errorStage")}: ${stage}`, `${t("queue.providerModel")}: ${providerName} / ${modelName}${currentRoute ? ` (${t("queue.currentRoute")})` : ""}`,
      ...(httpStatus ? [`HTTP: ${httpStatus}`] : []), `${t("queue.suggestedFix")}: ${suggestion}`, "", raw,
    ].join("\n");
    try { await navigator.clipboard.writeText(sanitizeFrontendError(content)); setCopyError(""); onNotify(t("queue.errorCopied")); }
    catch (failure) { setCopyError(t("recovery.copyFailed", { error: frontendErrorText(failure) })); }
  };
  return <Modal wide title={t("queue.errorDetails")} onClose={onClose} footer={<><button className="btn" onClick={() => void copy()}><Copy size={14}/>{t("queue.copyError")}</button>{["failed", "cancelled"].includes(task.status) && <button className="btn btn-primary" disabled={busy} onClick={onRetry}>{busy ? <Spinner size={14}/> : <RotateCcw size={14}/>} {t("queue.retry")}</button>}<button className="btn" onClick={onClose}>{t("common.close")}</button></>}>
    <div className="queue-error-heading"><span className="badge badge-danger">{t(diagnosis.titleKey)}</span><h3>{t(diagnosis.titleKey)}</h3></div>
    <dl className="queue-error-metadata">
      <div><dt>{t("queue.video")}</dt><dd>{video ? videoTitle(video) : task.videoId}</dd></div>
      <div><dt>{t("queue.errorStage")}</dt><dd>{stage}</dd></div>
      <div><dt>{t("queue.providerModel")}</dt><dd>{providerName} / {modelName}{currentRoute && <small>{t("queue.currentRouteHint")}</small>}</dd></div>
      <div><dt>{t("queue.httpStatus")}</dt><dd>{httpStatus || t("queue.notProvided")}</dd></div>
      <div><dt>{t("queue.taskId")}</dt><dd className="mono">{task.id}</dd></div>
      {task.errorId && <div><dt>{t("queue.errorId")}</dt><dd className="mono">{task.errorId}</dd></div>}
    </dl>
    <div className="queue-error-suggestion"><strong>{t("queue.suggestedFix")}</strong><p>{suggestion}</p><div className="actions"><button className="btn btn-sm btn-soft" onClick={() => navigate(actionTarget)}><ArrowUpRight size={13}/>{t("queue.openFixSettings")}</button><button className="text-btn" onClick={() => navigate(`settings:diagnostics${task.errorId ? `?errorId=${encodeURIComponent(task.errorId)}` : ""}`)}>{t("queue.openDiagnostics")}</button></div></div>
    <h3 className="queue-raw-heading">{t("queue.fullError")}</h3><pre className="queue-raw-error">{raw}</pre>
    {loadError&&<p className="danger-text">{loadError}</p>}{copyError && <p className="danger-text">{copyError}</p>}
  </Modal>;
}
