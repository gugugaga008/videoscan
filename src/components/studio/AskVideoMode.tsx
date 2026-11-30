import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { Brain, ChevronDown, MessageCircle, RefreshCw, Send, Square, Trash2, X } from "lucide-react";
import { Fragment, useCallback, useEffect, useRef, useState } from "react";
import { useI18n } from "../../i18n";
import type { AskStreamEvent, ChatMessage } from "../../types";
import { useStudio } from "./context";
import { studioMessages } from "./messages";
import { EmptyStudio } from "./shared";
import { clock, timestampParts } from "./utils";

interface StreamState {
  requestId: string;
  phase: "preparing" | "thinking" | "answering";
  statusText: string;
  reasoning: string;
  content: string;
  startedAt: number;
}

export function AskVideoMode({ active = true }: { active?: boolean }) {
  const { t, language } = useI18n(studioMessages);
  const { video, enqueue, seek, notify } = useStudio();
  const [messages, setMessages] = useState<ChatMessage[]>([]);
  const [question, setQuestion] = useState("");
  const [stream, setStream] = useState<StreamState | null>(null);
  const [elapsed, setElapsed] = useState(0);
  const [thinkingOpen, setThinkingOpen] = useState(true);
  const [loading, setLoading] = useState(true);
  const [historyError, setHistoryError] = useState("");
  const [streamError, setStreamError] = useState("");
  const [confirmClear, setConfirmClear] = useState(false);
  const [historyReload, setHistoryReload] = useState(0);
  const messageBox = useRef<HTMLDivElement>(null);
  const draft = useRef<HTMLTextAreaElement>(null);
  const sentQuestion = useRef("");
  const canAsk = Boolean(video.overview);
  const generating = Boolean(stream);

  const loadHistory = useCallback(async () => {
    const history = await invoke<ChatMessage[]>("list_video_chats", { videoId: video.id });
    setMessages(history);
    setHistoryError("");
  }, [video.id]);

  useEffect(() => {
    if (!active) return;
    let cancelled = false;
    setLoading(true);
    void invoke<ChatMessage[]>("list_video_chats", { videoId: video.id }).then((history) => {
      if (!cancelled) { setMessages(history); setHistoryError(""); }
    }).catch((cause) => {
      if (!cancelled) setHistoryError(t("studio.ask.historyError", { message: String(cause) }));
    }).finally(() => { if (!cancelled) setLoading(false); });
    return () => { cancelled = true; };
  }, [active, video.id, historyReload, t]);

  // Live stream events: preparing → thinking → answering → done/cancelled/error.
  useEffect(() => {
    if (!active) return;
    let disposed = false;
    let unlisten: UnlistenFn | undefined;
    void listen<AskStreamEvent>("ask-video-stream", (event) => {
      if (disposed) return;
      const data = event.payload;
      if (data.videoId !== video.id) return;
      setStream((current) => {
        if (current && current.requestId !== data.requestId) return current;
        if (data.phase === "preparing") return current
          ? { ...current, phase: "preparing", statusText: data.statusText }
          : { requestId: data.requestId, phase: "preparing", statusText: data.statusText, reasoning: "", content: "", startedAt: Date.now() };
        if (data.phase === "thinking") return current && { ...current, phase: "thinking", statusText: data.statusText, reasoning: current.reasoning + (data.reasoningDelta ?? "") };
        if (data.phase === "answering") return current && { ...current, phase: "answering", statusText: data.statusText, content: current.content + (data.contentDelta ?? "") };
        return current;
      });
      if (data.phase === "done" || data.phase === "cancelled") {
        setStream(null);
        if (data.phase === "cancelled") notify(t("studio.ask.stopped"));
        void loadHistory().catch(() => undefined);
      }
      if (data.phase === "error") {
        setStream(null);
        setStreamError(data.error || t("studio.error", { message: data.statusText }));
        setQuestion((current) => current.trim() ? current : sentQuestion.current);
      }
    }).then((stop) => { if (disposed) stop(); else unlisten = stop; }).catch(() => undefined);
    return () => { disposed = true; unlisten?.(); };
  }, [active, loadHistory, notify, t, video.id]);

  // Smooth stopwatch while a stream is live.
  useEffect(() => {
    if (!stream) return;
    const timer = window.setInterval(() => setElapsed((Date.now() - stream.startedAt) / 1000), 120);
    return () => window.clearInterval(timer);
  }, [stream]);

  useEffect(() => {
    if (active) messageBox.current?.scrollTo({ top: messageBox.current.scrollHeight, behavior: "instant" });
  }, [messages, stream, active]);

  const send = async (value: string) => {
    const text = value.trim();
    if (!text || !canAsk || generating || loading || historyError) return;
    const requestId = crypto.randomUUID();
    sentQuestion.current = text;
    setQuestion("");                                  // Clear the input the instant we send.
    setStreamError("");
    setThinkingOpen(true);
    setElapsed(0);
    setStream({ requestId, phase: "preparing", statusText: "", reasoning: "", content: "", startedAt: Date.now() });
    try {
      await invoke("ask_video", { videoId: video.id, question: text, requestId });
    } catch (cause) {
      // The backend already emitted an error event in most cases; this covers IPC failures.
      setStream((current) => current?.requestId === requestId ? null : current);
      setStreamError(String(cause));
      setQuestion((current) => current.trim() ? current : text);
    }
  };

  const stop = useCallback(async () => {
    const current = stream;
    if (!current) return;
    await invoke("cancel_ask_video", { requestId: current.requestId }).catch(() => undefined);
  }, [stream]);

  const clear = async () => {
    await invoke("clear_video_chats", { videoId: video.id });
    setMessages([]);
    setHistoryError("");
    setConfirmClear(false);
    notify(t("studio.ask.cleared"));
  };

  const renderAnswer = (message: ChatMessage, inlineContent?: string) => {
    const parts = timestampParts(inlineContent ?? message.content);
    const inlineSeconds = new Set(parts.flatMap((part) => part.sec === undefined ? [] : [part.sec]));
    return <>
      <div className="sw-message-content">{parts.map((part, index) => part.sec !== undefined && (video.meta?.duration ? part.sec <= video.meta.duration : true)
        ? <button type="button" className="sw-citation" key={index} onClick={() => seek(part.sec!)}>{part.text}</button>
        : <Fragment key={index}>{part.text}</Fragment>)}</div>
      {!inlineContent && (message.citations ?? []).some((citation) => !inlineSeconds.has(citation.sec)) && <div className="sw-message-citations">{message.citations.filter((citation) => Number.isFinite(citation.sec) && citation.sec >= 0 && !inlineSeconds.has(citation.sec) && (!video.meta?.duration || citation.sec <= video.meta.duration)).map((citation, index) => <button type="button" className="sw-citation" key={index} onClick={() => seek(citation.sec)}>[{clock(citation.sec)}] {citation.label}</button>)}</div>}
    </>;
  };

  return <div className="sw-chat-wrap sw-card">
    <div className="sw-card-header"><div><h3><MessageCircle size={17} />{t("studio.ask.title")}</h3><p className="sw-muted">{t("studio.ask.hint")}</p></div><button type="button" className="sw-button sw-small" disabled={generating || loading || !messages.length} onClick={() => setConfirmClear(true)}><Trash2 size={13} />{t("studio.ask.clear")}</button></div>
    {canAsk && <div className="sw-chat-suggestions">{["summary", "ocr", "highlights"].map((key) => <button type="button" className="sw-tag" disabled={generating || loading || Boolean(historyError)} key={key} onClick={() => { const suggestion = t(`studio.ask.suggestion.${key}`); void send(suggestion); }}>{t(`studio.ask.suggestion.${key}`)}</button>)}</div>}
    <div ref={messageBox} className="sw-chat-messages" role="log" aria-live="polite" aria-relevant="additions text">
      {!canAsk && <EmptyStudio title={t("studio.noOverview")} hint={t("studio.ask.noAnalysis")} label={t(video.extraction ? "studio.queue.overview" : "studio.queue.full")} action={() => void enqueue(video.extraction ? "overview" : "full")} disabled={generating} />}
      {loading && <p className="sw-muted" role="status">{t("studio.loading")}</p>}
      {historyError && <div className="sw-alert" role="alert"><span>{historyError}</span><button type="button" className="sw-button sw-small" disabled={generating} onClick={() => setHistoryReload((value) => value + 1)}><RefreshCw size={12} />{t("studio.retry")}</button></div>}
      {streamError && <div className="sw-alert" role="alert"><span>{streamError}</span><button type="button" className="sw-icon-button" aria-label={t("studio.close")} onClick={() => setStreamError("")}><X size={14} /></button></div>}
      {canAsk && !loading && !messages.length && !stream && !historyError && <EmptyStudio title={t("studio.ask.empty")} hint={t("studio.ask.emptyHint")} />}
      {messages.map((message) => <article key={message.id} className={`sw-message ${message.role === "user" ? "user" : "assistant"}`}>
        <div className="sw-message-meta"><strong>{t(message.role === "user" ? "studio.ask.user" : "studio.ask.assistant")}</strong>{message.createdAt && <time dateTime={message.createdAt}>{Number.isNaN(Date.parse(message.createdAt)) ? message.createdAt : new Date(message.createdAt).toLocaleString(language, { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" })}</time>}</div>
        {message.role !== "user" && message.reasoningContent && <details className="sw-thinking-history"><summary><Brain size={13} />{t("studio.ask.viewThinking")}<ChevronDown size={13} /></summary><div className="sw-thinking-box">{message.reasoningContent}</div></details>}
        {message.role === "user" ? <div className="sw-message-content">{message.content}</div> : renderAnswer(message)}
      </article>)}
      {stream && <>
        <article className="sw-message user sw-pending"><div className="sw-message-meta"><strong>{t("studio.ask.user")}</strong></div><div className="sw-message-content">{sentQuestion.current}</div></article>
        <article className="sw-message assistant sw-streaming" role="status">
          <div className="sw-message-meta"><strong>{t("studio.ask.assistant")}</strong><span className="sw-muted sw-mono">{stream.statusText || t("studio.ask.thinking")} · {elapsed.toFixed(1)}s</span></div>
          {(stream.reasoning || stream.phase === "thinking") && <div className="sw-thinking">
            <button type="button" className="sw-thinking-toggle" onClick={() => setThinkingOpen((value) => !value)} aria-expanded={thinkingOpen}>
              <span className="sw-thinking-dot" aria-hidden="true" /><Brain size={13} />{stream.phase === "thinking" ? t("studio.ask.thinkingSeconds", { seconds: elapsed.toFixed(1) }) : t("studio.ask.thoughtDone", { seconds: elapsed.toFixed(1) })}<ChevronDown size={13} className={thinkingOpen ? "sw-thinking-open" : ""} />
            </button>
            {thinkingOpen && stream.reasoning && <div className="sw-thinking-box">{stream.reasoning}</div>}
          </div>}
          {stream.phase === "answering" && !stream.content && <span className="sw-typing-dots" aria-hidden="true"><span /><span /><span /></span>}
          {stream.content && renderAnswer({ id: "", videoId: video.id, role: "assistant", content: "", citations: [], createdAt: "" }, stream.content)}
        </article>
      </>}
    </div>
    <form className="sw-chat-input-bar" onSubmit={(event) => { event.preventDefault(); void send(question); }}>
      <label className="sw-sr-only" htmlFor="sw-chat-draft">{t("studio.ask.placeholder")}</label>
      <textarea id="sw-chat-draft" ref={draft} value={question} rows={2} maxLength={20000} placeholder={t("studio.ask.placeholder")} disabled={!canAsk || generating || loading || Boolean(historyError)} onChange={(event) => setQuestion(event.target.value)} onKeyDown={(event) => {
        if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) { event.preventDefault(); void send(question); }
      }} />
      {generating
        ? <button type="button" className="sw-button sw-danger" onClick={() => void stop()}><Square size={14} />{t("studio.ask.stop")}</button>
        : <button type="submit" className="sw-button sw-primary" disabled={!canAsk || loading || !question.trim() || Boolean(historyError)}><Send size={14} />{t("studio.ask.send")}</button>}
    </form>
    <p className="sw-muted sw-input-hint">{t("studio.ask.enterHint")}</p>
    {confirmClear && <ClearChatDialog busy={generating} onCancel={() => setConfirmClear(false)} onConfirm={() => void clear()} />}
  </div>;
}

function ClearChatDialog({ busy, onCancel, onConfirm }: { busy: boolean; onCancel: () => void; onConfirm: () => void }) {
  const { t } = useI18n(studioMessages);
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => { const element = dialog.current; element?.showModal(); return () => element?.close(); }, []);
  return <dialog ref={dialog} className="sw-dialog sw-confirm-dialog" aria-labelledby="sw-clear-chat-title" onCancel={(event) => { event.preventDefault(); if (!busy) onCancel(); }}>
    <div className="sw-dialog-inner"><div className="sw-card-header"><h3 id="sw-clear-chat-title">{t("studio.ask.confirmClear")}</h3><button type="button" className="sw-icon-button" aria-label={t("studio.close")} disabled={busy} onClick={onCancel}><X size={16} /></button></div><p className="sw-muted">{t("studio.ask.clearHint")}</p>
      <div className="sw-actions"><button type="button" className="sw-button" disabled={busy} onClick={onCancel}>{t("studio.cancel")}</button><button type="button" className="sw-button sw-danger" disabled={busy} onClick={onConfirm}><Trash2 size={14} />{t("studio.ask.clear")}</button></div>
    </div>
  </dialog>;
}
