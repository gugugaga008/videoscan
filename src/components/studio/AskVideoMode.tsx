import { invoke } from "@tauri-apps/api/core";
import { MessageCircle, RefreshCw, Send, Trash2, X } from "lucide-react";
import { Fragment, useCallback, useEffect, useRef, useState } from "react";
import { useI18n } from "../../i18n";
import type { ChatMessage } from "../../types";
import { useStudio } from "./context";
import { studioMessages } from "./messages";
import { EmptyStudio } from "./shared";
import { clock, timestampParts } from "./utils";

export function AskVideoMode({ active = true }: { active?: boolean }) {
  const { t, language } = useI18n(studioMessages);
  const { video, busy, perform, enqueue, seek } = useStudio();
  const [messages, setMessages] = useState<ChatMessage[]>([]);
  const [question, setQuestion] = useState("");
  const [pendingQuestion, setPendingQuestion] = useState("");
  const [loading, setLoading] = useState(true);
  const [historyError, setHistoryError] = useState("");
  const [confirmClear, setConfirmClear] = useState(false);
  const [historyReload, setHistoryReload] = useState(0);
  const messageBox = useRef<HTMLDivElement>(null);
  const draft = useRef<HTMLTextAreaElement>(null);
  const sending = useRef(false);
  const canAsk = Boolean(video.overview);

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

  useEffect(() => {
    if (active) messageBox.current?.scrollTo({ top: messageBox.current.scrollHeight, behavior: "instant" });
  }, [messages, pendingQuestion, active]);

  const send = async (value: string) => {
    const text = value.trim();
    if (!text || !canAsk || busy || sending.current || loading || historyError) return;
    sending.current = true;
    setPendingQuestion(text);
    const result = await perform("ask-video", async () => {
      const answer = await invoke<ChatMessage>("ask_video", { videoId: video.id, question: text });
      // Both roles are persisted by the backend. Re-read instead of inventing local history IDs.
      try { await loadHistory(); }
      catch (cause) {
        setMessages((previous) => previous.some((message) => message.id === answer.id) ? previous : [...previous, answer]);
        setHistoryError(t("studio.ask.historyError", { message: String(cause) }));
      }
      return answer;
    });
    if (result.ok) setQuestion("");
    else {
      setQuestion(text);
      // A failed request may already have stored the user turn; keep the view authoritative.
      try { await loadHistory(); }
      catch (cause) { setHistoryError(t("studio.ask.historyError", { message: String(cause) })); }
    }
    setPendingQuestion("");
    sending.current = false;
    draft.current?.focus();
  };

  const clear = async () => {
    const result = await perform("clear-chat", async () => {
      await invoke("clear_video_chats", { videoId: video.id });
      setMessages([]);
      setHistoryError("");
    }, t("studio.ask.cleared"));
    if (result.ok) setConfirmClear(false);
  };

  const renderAnswer = (message: ChatMessage) => {
    const parts = timestampParts(message.content);
    const inlineSeconds = new Set(parts.flatMap((part) => part.sec === undefined ? [] : [part.sec]));
    return <>
      <div className="sw-message-content">{parts.map((part, index) => part.sec !== undefined && (video.meta?.duration ? part.sec <= video.meta.duration : true)
        ? <button type="button" className="sw-citation" key={index} onClick={() => seek(part.sec!)}>{part.text}</button>
        : <Fragment key={index}>{part.text}</Fragment>)}</div>
      {(message.citations ?? []).some((citation) => !inlineSeconds.has(citation.sec)) && <div className="sw-message-citations">{message.citations.filter((citation) => Number.isFinite(citation.sec) && citation.sec >= 0 && !inlineSeconds.has(citation.sec) && (!video.meta?.duration || citation.sec <= video.meta.duration)).map((citation, index) => <button type="button" className="sw-citation" key={index} onClick={() => seek(citation.sec)}>[{clock(citation.sec)}] {citation.label}</button>)}</div>}
    </>;
  };

  return <div className="sw-chat-wrap sw-card">
    <div className="sw-card-header"><div><h3><MessageCircle size={17} />{t("studio.ask.title")}</h3><p className="sw-muted">{t("studio.ask.hint")}</p></div><button type="button" className="sw-button sw-small" disabled={Boolean(busy) || loading || !messages.length} onClick={() => setConfirmClear(true)}><Trash2 size={13} />{t("studio.ask.clear")}</button></div>
    {canAsk && <div className="sw-chat-suggestions">{["summary", "ocr", "highlights"].map((key) => <button type="button" className="sw-tag" disabled={Boolean(busy) || loading || Boolean(historyError)} key={key} onClick={() => { const suggestion = t(`studio.ask.suggestion.${key}`); setQuestion(suggestion); void send(suggestion); }}>{t(`studio.ask.suggestion.${key}`)}</button>)}</div>}
    <div ref={messageBox} className="sw-chat-messages" role="log" aria-live="polite" aria-relevant="additions text">
      {!canAsk && <EmptyStudio title={t("studio.noOverview")} hint={t("studio.ask.noAnalysis")} label={t(video.extraction ? "studio.queue.overview" : "studio.queue.full")} action={() => void enqueue(video.extraction ? "overview" : "full")} disabled={Boolean(busy)} />}
      {loading && <p className="sw-muted" role="status">{t("studio.loading")}</p>}
      {historyError && <div className="sw-alert" role="alert"><span>{historyError}</span><button type="button" className="sw-button sw-small" disabled={Boolean(busy)} onClick={() => setHistoryReload((value) => value + 1)}><RefreshCw size={12} />{t("studio.retry")}</button></div>}
      {canAsk && !loading && !messages.length && !pendingQuestion && !historyError && <EmptyStudio title={t("studio.ask.empty")} hint={t("studio.ask.emptyHint")} />}
      {messages.map((message) => <article key={message.id} className={`sw-message ${message.role === "user" ? "user" : "assistant"}`}>
        <div className="sw-message-meta"><strong>{t(message.role === "user" ? "studio.ask.user" : "studio.ask.assistant")}</strong>{message.createdAt && <time dateTime={message.createdAt}>{Number.isNaN(Date.parse(message.createdAt)) ? message.createdAt : new Date(message.createdAt).toLocaleString(language, { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" })}</time>}</div>
        {message.role === "user" ? <div className="sw-message-content">{message.content}</div> : renderAnswer(message)}
      </article>)}
      {pendingQuestion && <>
        <article className="sw-message user sw-pending"><div className="sw-message-meta"><strong>{t("studio.ask.user")}</strong></div><div className="sw-message-content">{pendingQuestion}</div></article>
        <div className="sw-message assistant" role="status">{t("studio.ask.sending")}</div>
      </>}
    </div>
    <form className="sw-chat-input-bar" onSubmit={(event) => { event.preventDefault(); void send(question); }}>
      <label className="sw-sr-only" htmlFor="sw-chat-draft">{t("studio.ask.placeholder")}</label>
      <textarea id="sw-chat-draft" ref={draft} value={question} rows={2} maxLength={20000} placeholder={t("studio.ask.placeholder")} disabled={!canAsk || Boolean(busy) || loading || Boolean(historyError)} onChange={(event) => setQuestion(event.target.value)} onKeyDown={(event) => {
        if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) { event.preventDefault(); void send(question); }
      }} />
      <button type="submit" className="sw-button sw-primary" disabled={!canAsk || Boolean(busy) || loading || !question.trim() || Boolean(historyError)}><Send size={14} />{t(busy === "ask-video" ? "studio.ask.sending" : "studio.ask.send")}</button>
    </form>
    <p className="sw-muted sw-input-hint">{t("studio.ask.enterHint")}</p>
    {confirmClear && <ClearChatDialog busy={Boolean(busy)} onCancel={() => setConfirmClear(false)} onConfirm={() => void clear()} />}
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
