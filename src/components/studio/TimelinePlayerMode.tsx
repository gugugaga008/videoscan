import { reportFrontendFailure } from "../common/frontendErrors";
import { SafeImage } from "../common/SafeImage";
import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { ArrowDown, ArrowRight, ExternalLink, Film, Pause, Play, Plus, Scissors } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState, type PointerEvent } from "react";
import { useI18n } from "../../i18n";
import { api } from "../../api";
import type { DetailSegment, PlaybackInfo, PreviewProxyProgress, VideoRecord } from "../../types";
import { useStudio } from "./context";
import { studioMessages } from "./messages";
import type { StoryItem } from "./model";
import { EmptyStudio } from "./shared";
import { activeStory, clampTime, clock, isInputTarget, numberText, parseTime, storyItems, validRange } from "./utils";

export function TimelinePlayerMode({ active = true }: { active?: boolean }) {
  const { t } = useI18n(studioMessages);
  const { video, busy, seekRequest, currentTime, setCurrentTime, perform, replaceVideo, refresh, exportClip, enqueue, notify, openFile } = useStudio();
  const player = useRef<HTMLVideoElement>(null);
  const feed = useRef<HTMLDivElement>(null);
  const cards = useRef(new Map<string, HTMLButtonElement>());
  const appliedSeek = useRef(-1);
  const [duration, setDuration] = useState(video.meta?.duration ?? 0);
  const [playing, setPlaying] = useState(false);
  const [speed, setSpeed] = useState(1);
  const [layout, setLayout] = useState<"right" | "bottom">("right");
  const [follow, setFollow] = useState(true);
  const [mediaError, setMediaError] = useState("");
  const [playback, setPlayback] = useState<PlaybackInfo | null>(null);
  const [proxyProgress, setProxyProgress] = useState<PreviewProxyProgress | null>(null);
  const [loadingPlayback, setLoadingPlayback] = useState(true);
  const [fallback, setFallback] = useState(true);
  const [mediaReady, setMediaReady] = useState(false);
  const [failedImages, setFailedImages] = useState<Set<string>>(new Set());
  const [loadedImage, setLoadedImage] = useState("");
  const sourceKey = `${video.id}\n${video.filePath}\n${video.outputDir}`;
  const sourceRef = useRef(sourceKey);
  sourceRef.current = sourceKey;
  const currentTimeRef = useRef(currentTime);
  currentTimeRef.current = currentTime;
  const playbackRef = useRef<PlaybackInfo | null>(null);
  const resume = useRef({ sec: currentTime, play: false });
  const switching = useRef(false);
  const proxyRequest = useRef<object | null>(null);
  const autoRequested = useRef(false);
  const [seekText, setSeekText] = useState("");
  const [clipStart, setClipStart] = useState(0);
  const [clipEnd, setClipEnd] = useState(Math.min(duration, 10));
  const [clipLabel, setClipLabel] = useState("");
  const [customClip, setCustomClip] = useState(false);
  const [clipError, setClipError] = useState("");
  const stories = useMemo(() => storyItems(video), [video]);
  const currentStory = useMemo(() => activeStory(stories, currentTime), [stories, currentTime]);
  const bins = video.extraction?.bins ?? [];
  const segments = video.overview?.detailSegments ?? [];
  const canPlay = Boolean(playback && !fallback && (playback.proxyReady || playback.webviewCompatible));
  const generating = Boolean(playback?.proxyGenerating || proxyProgress?.stage === "generating");
  const previewFrames = useMemo(() => [
    ...(video.extraction?.frames ?? []),
    ...video.detailResults.flatMap((detail) => detail.frames),
  ].filter((frame) => frame.path && Number.isFinite(frame.timestamp) && !failedImages.has(frame.path))
    .sort((a, b) => a.timestamp - b.timestamp), [video.extraction, video.detailResults, failedImages]);
  const nearestFrame = previewFrames.reduce<(typeof previewFrames)[number] | null>((best, frame) =>
    !best || Math.abs(frame.timestamp - currentTime) < Math.abs(best.timestamp - currentTime) ? frame : best, null);
  const cover = [video.coverPath, video.extraction?.coverPath].find((path) => path && !failedImages.has(path));
  const previewPath = nearestFrame?.path || cover || "";

  const acceptPlaybackInfo = useCallback((info: PlaybackInfo) => {
    const previous = playbackRef.current;
    // An ensure response can arrive just after the completion event; keep the installed proxy.
    if (previous?.proxyReady && !info.proxyReady) return;
    if (previous?.streamUrl !== info.streamUrl) {
      switching.current = true;
      resume.current = { sec: currentTimeRef.current, play: resume.current.play || Boolean(player.current && !player.current.paused) };
      setMediaReady(false);
    }
    playbackRef.current = info;
    setPlayback(info);
    if (info.proxyReady) {
      setFallback(false);
      setMediaError("");
      setProxyProgress(null);
    } else if (!info.webviewCompatible) setFallback(true);
    else if (!previous) setFallback(false);
  }, []);

  const requestProxy = useCallback(async () => {
    if (proxyRequest.current || playbackRef.current?.proxyGenerating) return;
    const key = sourceKey;
    const request = {};
    proxyRequest.current = request;
    setProxyProgress({ videoId: video.id, percent: 0, stage: "generating", message: "" });
    try {
      const info = await api.ensurePreviewProxy(video.id);
      if (sourceRef.current === key) acceptPlaybackInfo(info);
    } catch (cause) {
      if (sourceRef.current === key) {
        const info = playbackRef.current;
        if (info) { playbackRef.current = { ...info, proxyGenerating: false }; setPlayback(playbackRef.current); }
        setProxyProgress({ videoId: video.id, percent: 0, stage: "error", message: String(cause) });
      }
    } finally {
      if (proxyRequest.current === request) proxyRequest.current = null;
    }
  }, [acceptPlaybackInfo, sourceKey, video.id]);

  const triggerFallback = useCallback((message: string) => {
    const element = player.current;
    resume.current = { sec: currentTimeRef.current, play: resume.current.play || Boolean(element && !element.paused) };
    switching.current = true;
    element?.pause();
    setPlaying(false);
    setMediaReady(false);
    setFallback(true);
    setMediaError(message);
    const cause=element?.error;
    void reportFrontendFailure("player",new Error(`${message}${cause?` · MediaError ${cause.code}: ${cause.message}`:""} · videoWidth=${element?.videoWidth??0} videoHeight=${element?.videoHeight??0}`),{videoId:video.id,codec:video.meta?.codec,pixFmt:video.meta?.pixFmt,playerFallback:true});
  }, [video.id,video.meta?.codec,video.meta?.pixFmt]);

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    const key = sourceKey;
    playbackRef.current = null;
    proxyRequest.current = null;
    autoRequested.current = false;
    setPlayback(null);
    setProxyProgress(null);
    setLoadingPlayback(true);
    setFallback(true);
    setMediaReady(false);
    setMediaError("");
    setFailedImages(new Set());
    setLoadedImage("");
    setDuration(video.meta?.duration ?? 0);
    const load = async () => {
      try {
        const info = await api.getVideoPlaybackInfo(video.id);
        if (!disposed && sourceRef.current === key) acceptPlaybackInfo(info);
      } catch (cause) {
        if (!disposed && sourceRef.current === key) setMediaError(t("studio.player.infoFailed", { message: String(cause) }));
      } finally {
        if (!disposed && sourceRef.current === key) setLoadingPlayback(false);
      }
    };
    void api.onProxyProgress((event) => {
      if (disposed || sourceRef.current !== key || event.videoId !== video.id) return;
      if (event.stage === "ready") { void load(); return; }
      setProxyProgress(event);
      if (event.stage === "error") {
        const info = playbackRef.current;
        if (info) { playbackRef.current = { ...info, proxyGenerating: false }; setPlayback(playbackRef.current); }
        setFallback(true);
      }
    }).then((off) => { if (disposed) off(); else unlisten = off; }).catch((cause) => {
      if (!disposed) setMediaError(t("studio.player.progressFailed", { message: String(cause) }));
    });
    void load();
    return () => { disposed = true; unlisten?.(); };
  }, [acceptPlaybackInfo, sourceKey, t, video.id]);

  useEffect(() => {
    if (playback?.proxyGenerating) autoRequested.current = true;
    if (!active || !playback || playback.webviewCompatible || playback.proxyReady || playback.proxyGenerating || autoRequested.current) return;
    autoRequested.current = true;
    void requestProxy();
  }, [active, playback, requestProxy]);

  // Recover if the completion event was emitted while this mode was being mounted.
  useEffect(() => {
    if (!generating) return;
    const key = sourceKey;
    let disposed = false;
    let pending = false;
    const timer = window.setInterval(() => {
      if (pending) return;
      pending = true;
      void api.getVideoPlaybackInfo(video.id).then((info) => {
        if (disposed || sourceRef.current !== key) return;
        acceptPlaybackInfo(info);
        if (!info.proxyReady && !info.proxyGenerating) {
          setProxyProgress((last) => last?.stage === "error" ? last : { videoId: video.id, percent: 0, stage: "error", message: t("studio.player.proxyStopped") });
        }
      }).catch((cause) => {
        if (!disposed && sourceRef.current === key) {
          setProxyProgress({ videoId: video.id, percent: 0, stage: "error", message: String(cause) });
          const info = playbackRef.current;
          if (info) { playbackRef.current = { ...info, proxyGenerating: false }; setPlayback(playbackRef.current); }
        }
      }).finally(() => { pending = false; });
    }, 1500);
    return () => { disposed = true; window.clearInterval(timer); };
  }, [acceptPlaybackInfo, generating, sourceKey, t, video.id]);

  useEffect(() => {
    if (!active || !canPlay || mediaReady) return;
    const timer = window.setTimeout(() => triggerFallback(t("studio.player.decodeTimeout")), 12_000);
    return () => window.clearTimeout(timer);
  }, [active, canPlay, mediaReady, playback?.streamUrl, t, triggerFallback]);

  const play = useCallback(async () => {
    if (!player.current) return;
    try { await player.current.play(); }
    catch (cause) {
      if (cause instanceof DOMException && cause.name === "NotSupportedError") triggerFallback(t("studio.player.mediaError"));
      else setMediaError(t("studio.player.playFailed", { message: String(cause) }));
    }
  }, [t, triggerFallback]);

  const localSeek = useCallback((sec: number, autoplay = false) => {
    const element = player.current;
    if (!Number.isFinite(sec)) return;
    const total = element && Number.isFinite(element.duration) ? element.duration : duration;
    const position = total > 0 ? clampTime(sec, total) : Math.max(0, sec);
    resume.current = { sec: position, play: autoplay || resume.current.play };
    if (element && element.readyState >= 1) element.currentTime = position;
    setCurrentTime(position);
    if (autoplay && element) void play();
  }, [duration, play, setCurrentTime]);

  const applyRequest = useCallback(() => {
    if (!active || !seekRequest || appliedSeek.current === seekRequest.sequence) return;
    appliedSeek.current = seekRequest.sequence;
    localSeek(seekRequest.sec, seekRequest.play);
  }, [active, localSeek, seekRequest]);

  useEffect(() => { applyRequest(); }, [applyRequest]);
  useEffect(() => { if (!active) player.current?.pause(); }, [active]);
  useEffect(() => { if (player.current) player.current.playbackRate = speed; }, [speed]);
  useEffect(() => {
    const element = player.current;
    return () => element?.pause();
  }, []);

  const togglePlay = useCallback(() => {
    const element = player.current;
    if (!element) return;
    if (element.paused) void play(); else element.pause();
  }, [play]);

  useEffect(() => {
    if (!active) return;
    const handleKey = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.ctrlKey || event.metaKey || event.altKey || event.isComposing
        || isInputTarget(event.target) || document.querySelector("dialog[open], [role='dialog'][aria-modal='true']")) return;
      if (event.code === "Space") { event.preventDefault(); togglePlay(); }
      if (event.key === "ArrowLeft" || event.key === "ArrowRight") {
        event.preventDefault();
        localSeek((player.current?.currentTime ?? currentTime) + (event.key === "ArrowLeft" ? -5 : 5));
      }
    };
    window.addEventListener("keydown", handleKey);
    return () => window.removeEventListener("keydown", handleKey);
  }, [active, currentTime, localSeek, togglePlay]);

  useEffect(() => {
    if (!active || !follow || !currentStory) return;
    const card = cards.current.get(currentStory.id);
    const container = feed.current;
    if (!card || !container) return;
    const cardRect = card.getBoundingClientRect();
    const feedRect = container.getBoundingClientRect();
    if (cardRect.top >= feedRect.top && cardRect.bottom <= feedRect.bottom) return;
    const reduceMotion = window.matchMedia("(prefers-reduced-motion: reduce)").matches || document.documentElement.dataset.reduceMotion === "true";
    container.scrollTo({ top: container.scrollTop + cardRect.top - feedRect.top - Math.max(0, (feedRect.height - cardRect.height) / 2), behavior: reduceMotion ? "instant" : "smooth" });
  }, [active, currentStory?.id, follow, layout]);

  useEffect(() => {
    if (customClip) return;
    const start = currentStory?.startSec ?? Math.max(0, currentTime - 5);
    const end = currentStory?.endSec ?? Math.min(duration, currentTime + 5);
    setClipStart(start);
    setClipEnd(duration > 0 ? Math.min(duration, end) : end);
    setClipLabel(currentStory?.title ?? t("studio.player.clipDefault", { time: clock(start) }));
  }, [currentStory?.id, customClip, duration, t]);

  const clickStory = (story: StoryItem) => {
    setCustomClip(true);
    setClipStart(story.startSec);
    setClipEnd(story.endSec);
    setClipLabel(story.title);
    localSeek(story.startSec, true);
  };

  const pointerSeek = (event: PointerEvent<HTMLDivElement>) => {
    const rect = event.currentTarget.getBoundingClientRect();
    if (rect.width > 0) localSeek((event.clientX - rect.left) / rect.width * duration);
  };

  const markDetail = async () => {
    if (!video.overview) { notify(t("studio.player.markNeedsOverview")); return; }
    const startSec = Math.max(0, Math.round((currentTime - 3) * 10) / 10);
    const endSec = Math.min(duration, Math.round((currentTime + 5) * 10) / 10);
    if (!validRange(startSec, endSec, duration)) { notify(t("studio.player.clipInvalid")); return; }
    const segment: DetailSegment = {
      id: crypto.randomUUID(), startSec, endSec,
      label: t("studio.player.detailLabel", { time: clock(currentTime) }),
      reason: t("studio.player.detailReason"), enabled: true, priority: "high",
    };
    await perform("mark-detail", async () => {
      const result = await invoke<VideoRecord>("update_detail_segments", { videoId: video.id, segments: [...segments, segment] });
      replaceVideo(result);
      await refresh();
    }, t("studio.player.detailAdded"));
  };

  const clipValid = validRange(clipStart, clipEnd, duration);
  const progress = duration > 0 ? Math.max(0, Math.min(100, currentTime / duration * 100)) : 0;
  return <div>
    <div className="sw-toolbar">
      <p className="sw-muted">{t("studio.player.hint")}</p>
      <button type="button" className="sw-button" onClick={() => setLayout((value) => value === "right" ? "bottom" : "right")}>
        {layout === "right" ? <ArrowDown size={14} /> : <ArrowRight size={14} />}{t(layout === "right" ? "studio.player.layoutBottom" : "studio.player.layoutRight")}
      </button>
    </div>
    <div className={`sw-player-layout ${layout}`}>
      <div className="sw-player-column">
        <div className="sw-video-stage">
          {(loadingPlayback || fallback || generating || proxyProgress?.stage === "error") && <div className="sw-compat-panel" aria-live="polite">
            <strong>{t(loadingPlayback ? "studio.player.loadingInfo" : generating ? "studio.player.proxyGenerating" : "studio.player.fallbackTitle")}</strong>
            {!loadingPlayback && playback && !playback.webviewCompatible && <p>{t("studio.player.compatReason", { codec: playback.codec, pixFmt: playback.pixFmt || t("studio.noData") })}</p>}
            {generating && <div className="sw-compat-progress"><progress max={100} value={proxyProgress?.percent ?? 0} aria-label={t("studio.player.proxyGenerating")} /><span>{t("studio.player.proxyPercent", { percent: Math.round(proxyProgress?.percent ?? 0) })}</span></div>}
            {proxyProgress?.stage === "error" && <p className="sw-error" role="alert">{t("studio.player.proxyFailed", { message: proxyProgress.message })}</p>}
            <div className="sw-actions">
              {!playback?.proxyReady && <button type="button" className="sw-button sw-primary" disabled={loadingPlayback || generating} onClick={() => void requestProxy()}>{t(proxyProgress?.stage === "error" ? "studio.player.retryProxy" : "studio.player.generateProxy")}</button>}
              {playback?.proxyReady && fallback && <button type="button" className="sw-button" onClick={() => { setMediaReady(false); setFallback(false); setMediaError(""); }}>{t("studio.player.retryPlayback")}</button>}
              <button type="button" className="sw-button" onClick={() => void openFile(video.filePath)}><ExternalLink size={14} />{t("studio.player.openSystem")}</button>
            </div>
          </div>}
          <div className="sw-video-wrap">
            {canPlay ? <video key={playback!.streamUrl} ref={player} src={playback!.streamUrl} controls playsInline preload="auto"
              onLoadedMetadata={(event) => {
                const element = event.currentTarget;
                if (element.videoWidth === 0 || element.videoHeight === 0) { triggerFallback(t("studio.player.zeroDimensions")); return; }
                const total = element.duration;
                if (Number.isFinite(total) && total > 0) setDuration(total);
                element.playbackRate = speed;
                element.currentTime = clampTime(resume.current.sec, Number.isFinite(total) ? total : duration);
                setCurrentTime(element.currentTime);
                setMediaError("");
                applyRequest();
                if (active && resume.current.play) void play();
              }}
              onLoadedData={(event) => {
                if (event.currentTarget.videoWidth === 0 || event.currentTarget.videoHeight === 0) { triggerFallback(t("studio.player.zeroDimensions")); return; }
                switching.current = false;
                setMediaReady(true);
              }}
              onCanPlay={(event) => {
                if (event.currentTarget.videoWidth === 0 || event.currentTarget.videoHeight === 0) { triggerFallback(t("studio.player.zeroDimensions")); return; }
                switching.current = false;
                setMediaReady(true);
              }}
              onWaiting={() => setMediaReady(false)}
              onTimeUpdate={(event) => { if (event.currentTarget.readyState >= 1) setCurrentTime(event.currentTarget.currentTime); }}
              onSeeking={(event) => { resume.current.sec = event.currentTarget.currentTime; setCurrentTime(event.currentTarget.currentTime); }}
              onPlay={() => { resume.current.play = true; setPlaying(true); }}
              onPause={() => { if (!switching.current) resume.current.play = false; setPlaying(false); }}
              onEnded={() => { resume.current.play = false; setPlaying(false); }}
              onRateChange={(event) => setSpeed(event.currentTarget.playbackRate)}
              onError={() => triggerFallback(t("studio.player.mediaError"))}
              aria-label={video.overview?.title || video.filename} /> : <div className="sw-frame-fallback">
              {previewPath ? <SafeImage key={previewPath} src={convertFileSrc(previewPath)} alt={nearestFrame ? t("studio.player.frameAt", { time: clock(nearestFrame.timestamp) }) : t("studio.player.coverPreview")}
                style={{ opacity: loadedImage === previewPath ? 1 : 0 }}
                onLoad={() => setLoadedImage(previewPath)}
                onError={(event) => {
                  event.currentTarget.style.display = "none";
                  setFailedImages((previous) => new Set(previous).add(previewPath));
                }} /> : <div className="sw-frame-empty"><Film size={32} aria-hidden="true" /><p>{t("studio.player.noPreviewFrames")}</p><p>{t("studio.player.fallbackHint")}</p></div>}
              {previewPath && <span className="sw-frame-caption">{nearestFrame ? t("studio.player.frameAt", { time: clock(nearestFrame.timestamp) }) : t("studio.player.coverPreview")}</span>}
            </div>}
            <div className="sw-player-hud">
              {currentStory && <span className="sw-hud-story">{t("studio.player.current", { title: currentStory.title })}</span>}
              <span>{t("studio.player.time", { current: clock(currentTime), total: clock(duration) })}</span>
            </div>
          </div>
          {!canPlay && previewFrames.length > 0 && <p className="sw-frame-hint">{t("studio.player.galleryHint")}</p>}
          {mediaError && <div className="sw-alert" role="alert">{mediaError}</div>}
          <div className="sw-player-controls">
            <div className="sw-toolbar sw-controls-row">
              <div className="sw-actions">
                <button type="button" className="sw-button sw-primary" onClick={togglePlay} disabled={!canPlay || duration <= 0}>{playing ? <Pause size={14} /> : <Play size={14} />}{t(playing ? "studio.player.pause" : "studio.player.play")}</button>
                {[-10, -5, 5, 10].map((seconds) => <button type="button" key={seconds} className="sw-button sw-small" aria-label={t("studio.player.skip", { seconds })} disabled={duration <= 0} onClick={() => localSeek(currentTime + seconds)}>{seconds > 0 ? "+" : ""}{seconds}</button>)}
                <label className="sw-speed"><span className="sw-sr-only">{t("studio.player.speed")}</span><select value={speed} onChange={(event) => setSpeed(Number(event.target.value))}>
                  {Array.from(new Set([0.5, 1, 1.5, 2, 3, speed])).sort((a, b) => a - b).map((rate) => <option key={rate} value={rate}>{t("studio.player.rate", { rate })}</option>)}
                </select></label>
              </div>
              <button type="button" className="sw-button sw-violet" disabled={Boolean(busy) || duration <= 0 || !video.overview} title={!video.overview ? t("studio.player.markNeedsOverview") : undefined} onClick={() => void markDetail()}><Plus size={14} />{t("studio.player.markDetail")}</button>
            </div>
            <form className="sw-seek-form" onSubmit={(event) => {
              event.preventDefault(); const sec = parseTime(seekText);
              if (sec === null || sec > duration) { notify(t("studio.player.seekInvalid")); return; }
              localSeek(sec, true);
            }}>
              <label htmlFor="sw-seek-input" className="sw-sr-only">{t("studio.player.seekInput")}</label>
              <input id="sw-seek-input" value={seekText} onChange={(event) => setSeekText(event.target.value)} placeholder={t("studio.player.seekInput")} />
              <button type="submit" className="sw-button sw-small" disabled={duration <= 0}><Play size={12} />{t("studio.player.jump")}</button>
            </form>
            <label className="sw-sr-only" htmlFor="sw-playback-position">{t("studio.player.seek")}</label>
            <input id="sw-playback-position" className="sw-scrubber" type="range" min={0} max={duration || 1} step="0.05" value={Math.min(duration || 1, currentTime)} disabled={duration <= 0} onChange={(event) => localSeek(Number(event.target.value))} aria-valuetext={clock(currentTime)} />
            <div className="sw-timeline-tracks" onPointerDown={(event) => {
              if (duration <= 0 || (event.target as Element).closest("button")) return;
              event.preventDefault(); event.currentTarget.setPointerCapture(event.pointerId); pointerSeek(event);
            }} onPointerMove={(event) => { if (event.currentTarget.hasPointerCapture(event.pointerId)) pointerSeek(event); }} onPointerUp={(event) => { if (event.currentTarget.hasPointerCapture(event.pointerId)) event.currentTarget.releasePointerCapture(event.pointerId); }}>
              <div className="sw-playhead" style={{ left: `${progress}%` }} aria-hidden="true" />
              <div className="sw-track-label"><span>{t("studio.player.heat")}</span><span className="sw-mono">{clock(currentTime)}</span></div>
              <div className="sw-heat-track">{bins.map((bin) => <button type="button" key={bin.idx} className={`sw-heat-bin ${bin.kind === "hot" ? "hot" : bin.kind === "cold" ? "cold" : "normal"}`} style={{ left: `${duration > 0 ? bin.t0 / duration * 100 : 0}%`, width: `${duration > 0 ? Math.max(0, Math.min(duration, bin.t1) - bin.t0) / duration * 100 : 0}%` }} title={t("studio.player.heatBin", { start: clock(bin.t0), end: clock(bin.t1), kind: t(bin.kind === "hot" ? "studio.gallery.hot" : bin.kind === "cold" ? "studio.gallery.cold" : "studio.gallery.normal"), score: numberText(bin.score, 3) })} onClick={() => localSeek(bin.t0, true)} />)}</div>
              <div className="sw-track-label">{t("studio.player.highlights")}</div>
              <div className="sw-marker-track">{(video.overview?.highlights ?? []).map((item, index) => <button type="button" key={index} className="sw-segment highlight" style={rangeStyle(item.startSec, item.endSec, duration)} title={`${clock(item.startSec)}–${clock(item.endSec)} · ${item.title}`} aria-label={item.title} onClick={() => { setCustomClip(true); setClipStart(item.startSec); setClipEnd(item.endSec); setClipLabel(item.title); localSeek(item.startSec, true); }} />)}</div>
              <div className="sw-track-label">{t("studio.player.details")}</div>
              <div className="sw-marker-track">{segments.map((item) => <button type="button" key={item.id} className={`sw-segment detail ${item.enabled ? "" : "disabled"}`} style={rangeStyle(item.startSec, item.endSec, duration)} title={`${clock(item.startSec)}–${clock(item.endSec)} · ${item.label}`} aria-label={item.label} onClick={() => localSeek(item.startSec, true)} />)}</div>
            </div>
          </div>
        </div>
        <form className="sw-card sw-clip-editor" onSubmit={(event) => { event.preventDefault(); if (!clipValid) { setClipError(t("studio.player.clipInvalid")); return; } setClipError(""); void exportClip(clipStart, clipEnd, clipLabel.trim() || t("studio.player.clipDefault", { time: clock(clipStart) })); }}>
          <h3>{t("studio.player.clipTitle")}</h3>
          <div className="sw-clip-fields">
            <label className="sw-field"><span>{t("studio.player.clipStart")}</span><input type="number" min="0" max={duration || undefined} step="0.1" value={Number.isFinite(clipStart) ? clipStart : ""} onChange={(event) => { setClipStart(event.target.valueAsNumber); setCustomClip(true); }} required /></label>
            <label className="sw-field"><span>{t("studio.player.clipEnd")}</span><input type="number" min="0" max={duration || undefined} step="0.1" value={Number.isFinite(clipEnd) ? clipEnd : ""} onChange={(event) => { setClipEnd(event.target.valueAsNumber); setCustomClip(true); }} required /></label>
            <label className="sw-field"><span>{t("studio.player.clipLabel")}</span><input value={clipLabel} onChange={(event) => { setClipLabel(event.target.value); setCustomClip(true); }} /></label>
          </div>
          <div className="sw-toolbar"><div className="sw-actions">
            <button type="button" className="sw-button sw-small" onClick={() => { setClipStart(Math.round(currentTime * 10) / 10); setCustomClip(true); }}>{t("studio.player.useCurrentStart")}</button>
            <button type="button" className="sw-button sw-small" onClick={() => { setClipEnd(Math.round(currentTime * 10) / 10); setCustomClip(true); }}>{t("studio.player.useCurrentEnd")}</button>
          </div><button type="submit" className="sw-button sw-amber" disabled={Boolean(busy) || !clipValid}><Scissors size={14} />{t("studio.player.clip")}</button></div>
          {clipError && <p className="sw-error" role="alert">{clipError}</p>}
        </form>
      </div>
      <section className="sw-story-panel">
        <div className="sw-card-header"><h3>{t("studio.player.story")}</h3><span className="sw-badge">{t("studio.count.segments", { count: stories.length })}</span></div>
        <label className="sw-checkbox sw-follow"><input type="checkbox" checked={follow} onChange={(event) => setFollow(event.target.checked)} />{t("studio.player.autoScroll")}</label>
        <div className="sw-timeline-feed" ref={feed}>
          {stories.map((story) => <button type="button" ref={(node) => { if (node) cards.current.set(story.id, node); else cards.current.delete(story.id); }} className={`sw-story-card ${story.kind} ${currentStory?.id === story.id ? "active" : ""}`} key={story.id} aria-current={currentStory?.id === story.id ? "true" : undefined} onClick={() => clickStory(story)}>
            <div className="sw-story-top"><span className="sw-mono">{clock(story.startSec)}–{clock(story.endSec)}</span><span className={`sw-badge ${story.kind === "detail" ? "sw-violet" : story.kind === "highlight" ? "sw-amber" : ""}`}>{t(`studio.player.kind.${story.kind}`)}</span></div>
            <strong>{story.title}</strong>{story.description && <p>{story.description}</p>}
          </button>)}
          {!stories.length && <EmptyStudio title={t("studio.noOverview")} hint={t("studio.noOverviewHint")} label={t(video.extraction ? "studio.queue.overview" : "studio.queue.full")} action={() => void enqueue(video.extraction ? "overview" : "full")} disabled={Boolean(busy)} />}
        </div>
      </section>
    </div>
  </div>;
}

function rangeStyle(start: number, end: number, duration: number) {
  const left = duration > 0 ? Math.max(0, Math.min(100, start / duration * 100)) : 0;
  return { left: `${left}%`, width: `${duration > 0 ? Math.min(100 - left, Math.max(0.35, (end - start) / duration * 100)) : 0}%` };
}
