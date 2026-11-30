import { api } from "../../api";

let knownSecrets: string[] = [];
export function setFrontendSecrets(values: string[]): void {
  knownSecrets = [...new Set(values.filter(value => value.trim().length >= 4))].sort((a, b) => b.length - a.length);
}

/** All UI errors, clipboard details and frontend reports pass through the same scrubber. */
export function sanitizeFrontendError(value: string): string {
  let safe = value;
  knownSecrets.forEach(secret => { safe = safe.split(secret).join("[REDACTED]"); });
  return safe
    .replace(/\bBearer\s+[^\s"'<>;,]+/gi, "Bearer [REDACTED]")
    .replace(/\bsk-[a-z0-9_-]{8,}/gi, "sk-[REDACTED]")
    .replace(/(["'](?:api[-_]?key|authorization|x-api-key|access[-_]?token|refresh[-_]?token|password|secret)["']\s*:\s*)(["'])(?:\\.|(?!\2)[^\\])*?\2/gi, '$1"[REDACTED]"')
    .replace(/((?:api[-_]?key|authorization|x-api-key|access[-_]?token|password|secret)\s*[:=]\s*)([^\s,;\r\n]+)/gi, "$1[REDACTED]")
    .replace(/([?&](?:token|api[-_]?key|key|secret|access_token)=)[^&#\s]+/gi, "$1[REDACTED]")
    .replace(/(https?:\/\/)[^/\s:@]+:[^/\s@]+@/gi, "$1[REDACTED]@");
}

export function frontendErrorText(error: unknown): string {
  const seen = new WeakSet<object>();
  const describe = (value: unknown, depth = 0): string => {
    if (depth > 6) return "[Nested error]";
    if (value instanceof Error) {
      if (seen.has(value)) return "[Circular error]";
      seen.add(value);
      return `${value.stack || `${value.name}: ${value.message}`}${value.cause ? `\nCaused by: ${describe(value.cause, depth + 1)}` : ""}`;
    }
    if (typeof value === "string") return value;
    try {
      return JSON.stringify(value, (key, item: unknown) => {
        if (/^(api[-_]?key|authorization|x-api-key|headers|token|password|secret)$/i.test(key)) return "[REDACTED]";
        if (item && typeof item === "object") {
          if (seen.has(item)) return "[Circular]";
          seen.add(item);
        }
        return item;
      }) ?? String(value);
    } catch { return String(value); }
  };
  return sanitizeFrontendError(describe(error));
}

export type FrontendReportResult = { status: "saved" | "unavailable" | "failed"; reason?: string };
const recentReports = new Map<string, { at: number; result: Promise<FrontendReportResult> }>();
export function reportFrontendFailure(stage: string, error: unknown, context: Record<string, unknown> = {}): Promise<FrontendReportResult> {
  const rawError = frontendErrorText(error);
  const summary = sanitizeFrontendError(error instanceof Error ? error.message : rawError.split("\n")[0]).slice(0, 500);
  const key = `${stage}:${context.videoId??""}:${rawError}`;
  const previous = recentReports.get(key);
  if (previous && Date.now() - previous.at < 5000) return previous.result;
  const result = (async (): Promise<FrontendReportResult> => {
    if (!api.isDesktop()) return { status: "unavailable" };
    try {
      await api.reportFrontendError(stage, summary, rawError, frontendErrorText(context));
      return { status: "saved" };
    } catch (failure) {
      const reason = frontendErrorText(failure);
      return { status: /(?:unknown|not found|not registered|unrecognized|未找到|不存在).*command|command.*(?:unknown|not found|not registered|unrecognized|未找到|不存在)/i.test(reason) ? "unavailable" : "failed", reason };
    }
  })();
  recentReports.set(key, { at: Date.now(), result });
  if (recentReports.size > 20) recentReports.delete(recentReports.keys().next().value!);
  return result;
}
