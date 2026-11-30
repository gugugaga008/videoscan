import type { PipelineProgressEvent, QueueTask } from "../../types";
import { sanitizeFrontendError } from "../common/frontendErrors";

export interface TaskDiagnosis { category: string; titleKey: string; suggestionKey: string; actionTarget: string; httpStatus: number | null }
export function diagnoseTaskError(raw: string, category?: string | null): TaskDiagnosis {
  const httpStatus = Number(raw.match(/(?:HTTP(?:\/\S+)?\s*[:=]?\s*|status(?:\s+code)?[\s:=]+)([45]\d\d)\b/i)?.[1]) || null;
  let kind = "unknown";
  if (httpStatus === 401 || httpStatus === 403 || /InvalidApiKey|API.?Key.*(?:无效|为空|过期|invalid|missing)|unauthorized|forbidden/i.test(raw) || category === "vlm_auth") kind = "auth";
  else if (httpStatus === 429 || /rate.?limit|too many requests|限流/i.test(raw) || category === "vlm_rate_limit") kind = "rateLimit";
  else if (httpStatus === 404 || /model_not_found|模型.*不存在/i.test(raw)) kind = "model";
  else if (httpStatus === 504 || /timed?\s*out|timeout|超时/i.test(raw) || category === "vlm_timeout") kind = "timeout";
  else if (/sqlite|disk|permission|磁盘|权限|空间不足/i.test(raw) || category === "storage") kind = "storage";
  else if (/hevc|videoWidth=0|codec|解码/i.test(raw) || category === "codec") kind = "codec";
  else if (/ffmpeg|ffprobe|exit code/i.test(raw) || category === "ffmpeg") kind = "ffmpeg";
  else if (/connect|dns|proxy|tls|10061|网络|代理/i.test(raw) || category === "network") kind = "network";
  else if (/json|choices\[0\]|空文本|empty response/i.test(raw) || category === "vlm_bad_response") kind = "response";
  else if (/配置|供应商|模型|base.?url|provider|config/i.test(raw) || category === "config") kind = "config";
  else if (httpStatus || category === "vlm_api" || category === "vlm_http") kind = "api";
  const targets: Record<string, string> = { auth: "providers", rateLimit: "concurrency", model: "routing", timeout: "providers", storage: "storage", ffmpeg: "deps", network: "providers", response: "routing", config: "routing", api: "providers" };
  return { category: kind, titleKey: `queue.error.${kind}`, suggestionKey: `queue.fix.${kind}`, actionTarget: `settings:${targets[kind] || "diagnostics"}`, httpStatus };
}
export function taskErrorSummary(message: string): string {
  const safe = sanitizeFrontendError(message).replace(/\s+/g, " ").trim();
  return safe.length > 240 ? `${safe.slice(0, 240)}…` : safe;
}
export interface RetryState { message: string; until: number | null; attempt: string }
export function retrySecondsRemaining(retry: RetryState, now: number): number | null {
  return retry.until === null ? null : Math.max(0, Math.ceil((retry.until - now) / 1000));
}
export function taskRetryState(task: QueueTask, events: PipelineProgressEvent[]): RetryState | null {
  if (task.status !== "running") return null;
  const latest = events.at(-1);
  const notice = [...events].reverse().find(event => event.level === "warn" && /重试|retry/i.test(event.message));
  if (notice && latest && latest.timestamp > notice.timestamp && (latest.stage !== notice.stage || latest.streamChunk || latest.level === "error" || latest.progress > notice.progress)) return null;
  const useNotice = notice && (!task.lastStatusNote || notice.timestamp >= task.updatedAt);
  const message = useNotice ? notice.message : task.lastStatusNote ?? notice?.message;
  if (!message || !/重试|retry/i.test(message)) return null;
  const delay = message.match(/([\d.]+)\s*(?:秒|s(?:ec(?:onds?)?)?)\s*(?:后|before|until|to|后重试)/i)
    ?? message.match(/(?:in|after|等待)\s*([\d.]+)\s*(?:秒|s(?:ec(?:onds?)?)?)/i);
  const started = Date.parse(useNotice ? notice.timestamp : task.updatedAt);
  const seconds = delay ? Number(delay[1]) : NaN;
  const until = Number.isFinite(started) && Number.isFinite(seconds) ? started + seconds * 1000 : null;
  const attempt = message.match(/(?:第\s*)?(\d+\s*\/\s*\d+)\s*(?:次重试|retr)/i)?.[1] ?? "";
  return { message: sanitizeFrontendError(message), until, attempt };
}
