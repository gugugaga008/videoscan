import { reportFrontendFailure } from "../common/frontendErrors";
import { SafeImage } from "../common/SafeImage";
import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { ArrowDown, ArrowRight, ExternalLink, Film, Pause, Play, Plus, Scissors, X, Zap } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState, type PointerEvent } from "react";
import { useI18n } from "../../i18n";
import { api } from "../../api";
import type { DetailSegment, PlaybackInfo, PreviewProxyProgress, VideoRecord } from "../../types";
import { useStudio } from "./context";
import { studioMessages } from "./messages";
import type { StoryItem } from "./model";
import { EmptyStudio } from "./shared";
import { activeStory, clampTime, clock, isInputTarget, numberText, parseTime, storyItems, validRange } from "./utils";

/** Session-level native decode cache: "codec:pixFmt" → WebView2 plays the source file? */
const sessionNativeSupport = new Map<string, boolean>();

const GPU_LABELS: Record<string, string> = { "h264_nvenc": "NVENC", "h264_qsv": "QSV", "h264_amf": "AMF" };

type PlayerMode = "proxy" | "native" | "live" | "probe";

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
  const [playerMode, setPlayerMode] = useState<PlayerMode>("native");
  const [streamOffsetSec, setStreamOffsetSec] = useState(0);
  const [liveGen, setLiveGen] = useState(0);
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
  const playerModeRef = useRef<PlayerMode>("native");
  playerModeRef.current = playerMode;
  const resume = useRef({ sec: currentTime, play: false });
  const switching = useRef(false);
  const proxyRequest = useRef<object | null>(null);
  const [seekText, setSeekText] = useState("");
  const [clipStart, setClipStart] = useState(0);
  const [clipEnd, setClipEnd] = useState(Math.min(duration, 10));
  const [clipLabel, setClipLabel] = useState("");
  const [customClip, setCustomClip] = useState(false);
  const [clipError, setClipError] = useState("");
  const [clipEditorOpen, setClipEditorOpen] = useState(false);
  const clipDialog = useRef<HTMLDialogElement>(null);
  const probeTimer = useRef<number | undefined>(undefined);
  const liveSeekTimer = useRef<number | undefined>(undefined);
  const liveSeekTarget = useRef(0);
  const stories = useMemo(() => storyItems(video), [video]);
  const currentStory = useMemo(() => activeStory(stories, currentTime), [stories, currentTime]);
  const bins = video.extraction?.bins ?? [];
  const segments = video.overview?.detailSegments ?? [];
  const liveMode = playerMode === "live";
  const generating = Boolean(playback?.proxyGenerating || proxyProgress?.stage === "generating");
  const hwLabel = playback ? GPU_LABELS[playback.hwEncoder] ?? "CPU" : "CPU";
  const previewFrames = useMemo(() => [
    ...(video.extraction?.frames ?? []),
    ...video.detailResults.flatMap((detail) => detail.frames),
  ].filter((frame) => frame.path && Number.isFinite(frame.timestamp) && !failedImages.has(frame.path))
    .sort((a, b) => a.timestamp - b.timestamp), [video.extraction, video.detailResults, failedImages]);
  const nearestFrame = previewFrames.reduce<(typeof previewFrames)[number] | null>((best, frame) =>
    !best || Math.abs(frame.timestamp - currentTime) < Math.abs(best.timestamp - currentTime) ? frame : best, null);
  const cover = [video.coverPath, video.extraction?.coverPath].find((path) => path && !failedImages.has(path));
  const previewPath = nearestFrame?.path || cover || "";

  const activeUrl = useMemo(() => {
    if (!playback) return "";
    if (playerMode === "proxy") return playback.streamUrl;
    if (playerMode === "live") {
      const separator = playback.liveUrlTemplate.includes("?") ? "&" : "?";
      return `${playback.liveUrlTemplate}${separator}start=${Math.max(0, streamOffsetSec).toFixed(3)}&gen=${liveGen}`;
    }
    return playback.sourceUrl;
  }, [playback, playerMode, streamOffsetSec, liveGen]);
  const activeUrlRef = useRef(activeUrl);
  const showVideo = Boolean(playback) && !fallback;

  const enterMode = useCallback((mode: PlayerMode, url: string) => {
    if (activeUrlRef.current && activeUrlRef.current !== url) {
      switching.current = true;
      resume.current = { sec: currentTimeRef.current, play: resume.current.play || Boolean(player.current && !player.current.paused) };
      setMediaReady(false);
    }
    activeUrlRef.current = url;
    setPlayerMode(mode);
  }, []);

  const applyInfo = useCallback((info: PlaybackInfo) => {
    playbackRef.current = info;
    setPlayback(info);
    setFallback(false);
    setMediaError("");
    if (info.proxyReady) {
      enterMode("proxy", info.streamUrl);
      setProxyProgress(null);
      return;
    }
    const decideLive = () => enterMode("live", `${info.liveUrlTemplate}&start=0&gen=0`);
    if (info.playbackMode === "native") {
      enterMode("native", info.sourceUrl);
      return;
    }
    if (info.playbackMode === "probe_native") {
      const key = `${info.codec}:${info.pixFmt}`;
      const cached = sessionNativeSupport.get(key);
      if (cached === true) {
        enterMode("native", info.sourceUrl);
        return;
      }
      if (cached === false) {
        decideLive();
        return;
      }
      // First time this session sees this codec pair: probe once on the real element.
      enterMode("probe", info.sourceUrl);
      if (probeTimer.current) window.clearTimeout(probeTimer.current);
      probeTimer.current = window.setTimeout(() => {
        probeTimer.current = undefined;
        sessionNativeSupport.set(key, false);
        setMediaError("");
        decideLive();
      }, 1800);
      return;
    }
    decideLive();
  }, [enterMode]);

  const requestProxy = useCallback(async () => {
    if (proxyRequest.current || playbackRef.current?.proxyGenerating) return;
    const key = sourceKey;
    const request = {};
    proxyRequest.current = request;
    setProxyProgress({ videoId: video.id, percent: 0, stage: "generating", message: "" });
    try {
      const info = await api.ensurePreviewProxy(video.id);
      if (sourceRef.current === key) applyInfo(info);
    } catch (cause) {
      if (sourceRef.current === key) {
        const info = playbackRef.current;
        if (info) { playbackRef.current = { ...info, proxyGenerating: false }; setPlayback(playbackRef.current); }
        setProxyProgress({ videoId: video.id, percent: 0, stage: "error", message: String(cause) });
      }
    } finally {
      if (proxyRequest.current === request) proxyRequest.current = null;
    }
  }, [applyInfo, sourceKey, video.id]);

  const cancelProxy = useCallback(async () => {
    const key = sourceKey;
    try {
      const info = await api.cancelPreviewProxy(video.id);
      if (sourceRef.current === key) applyInfo(info);
    } catch (cause) {
      notify(String(cause));
    }
  }, [applyInfo, notify, sourceKey, video.id]);

  const triggerFallback = useCallback((message: string) => {
    const element = player.current;
    resume.current = { sec: currentTimeRef.current, play: resume.current.play || Boolean(element && !element.paused) };
    switching.current = true;
    element?.pause();
    setPlaying(false);
    setMediaReady(false);
    setFallback(true);
    setMediaError(message);
    const cause = element?.error;
    void reportFrontendFailure("player", new Error(`${message}${cause ? ` · MediaError ${cause.code}: ${cause.message}` : ""} · videoWidth=${element?.videoWidth ?? 0} videoHeight=${element?.videoHeight ?? 0}`), { videoId: video.id, codec: video.meta?.codec, pixFmt: video.meta?.pixFmt, playerFallback: true });
  }, [video.id, video.meta?.codec, video.meta?.pixFmt]);

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    const key = sourceKey;
    playbackRef.current = null;
    activeUrlRef.current = "";
    proxyRequest.current = null;
    setPlayback(null);
    setProxyProgress(null);
    setLoadingPlayback(true);
    setFallback(true);
    setMediaReady(false);
    setMediaError("");
    setFailedImages(new Set());
    setLoadedImage("");
    setDuration(video.meta?.duration ?? 0);
    setStreamOffsetSec(0);
    setLiveGen(0);
    if (probeTimer.current) { window.clearTimeout(probeTimer.current); probeTimer.current = undefined; }
    if (liveSeekTimer.current) { window.clearTimeout(liveSeekTimer.current); liveSeekTimer.current = undefined; }
    // Leaving a video stops its realtime transcode immediately (no orphan FFmpeg).
    void api.stopLiveStream().catch(() => undefined);
    const load = async () => {
      try {
        const info = await api.getVideoPlaybackInfo(video.id);
        if (!disposed && sourceRef.current === key) applyInfo(info);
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
      }
    }).then((off) => { if (disposed) off(); else unlisten = off; }).catch((cause) => {
      if (!disposed) setMediaError(t("studio.player.progressFailed", { message: String(cause) }));
    });
    void load();
    return () => { disposed = true; unlisten?.(); };
  }, [applyInfo, sourceKey, t, video.id]);

  const play = useCallback(async () => {
    if (!player.current) return;
    try { await player.current.play(); }
    catch (cause) {
      if (cause instanceof DOMException && cause.name === "NotSupportedError") triggerFallback(t("studio.player.mediaError"));
      else setMediaError(t("studio.player.playFailed", { message: String(cause) }));
    }
  }, [t, triggerFallback]);

  const localSeek = useCallback((sec: number, autoplay = false) => {
    if (!Number.isFinite(sec)) return;
    const position = duration > 0 ? clampTime(sec, duration) : Math.max(0, sec);
    resume.current = { sec: position, play: autoplay || resume.current.play };
    setCurrentTime(position);
    if (playerModeRef.current === "live") {
      // Realtime streams restart at the target second; debounce rapid scrubbing 150ms.
      liveSeekTarget.current = position;
      if (liveSeekTimer.current) window.clearTimeout(liveSeekTimer.current);
      liveSeekTimer.current = window.setTimeout(() => {
        liveSeekTimer.current = undefined;
        const target = liveSeekTarget.current;
        setStreamOffsetSec(target);
        setLiveGen((value) => value + 1);
      }, 150);
      if (autoplay) resume.current.play = true;
    } else {
      const element = player.current;
      if (element && element.readyState >= 1) element.currentTime = position;
      if (autoplay && element) void play();
    }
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
    return () => {
      element?.pause();
      if (probeTimer.current) { window.clearTimeout(probeTimer.current); probeTimer.current = undefined; }
      if (liveSeekTimer.current) { window.clearTimeout(liveSeekTimer.current); liveSeekTimer.current = undefined; }
      void api.stopLiveStream().catch(() => undefined);
    };
  }, []);

  useEffect(() => { if (clipEditorOpen) clipDialog.current?.showModal(); }, [clipEditorOpen]);

  const togglePlay = useCallback(() => {
    const element = player.current;
    if (!element) return;
    if (element.paused) {
      if (liveMode && element.ended) localSeek(resume.current.sec, true);
      else void play();
    } else element.pause();
  }, [liveMode, localSeek, play]);

  // 12-second decode watchdog: native/proxy/live modes that never paint fall back to
  // real keyframes + system-player options instead of hanging on a black screen.
  useEffect(() => {
    if (!active || loadingPlayback || !showVideo || mediaReady || playerMode === "probe" || !activeUrl) return;
    const timer = window.setTimeout(() => triggerFallback(t("studio.player.decodeTimeout")), 12_000);
    return () => window.clearTimeout(timer);
  }, [active, loadingPlayback, showVideo, mediaReady, playerMode, activeUrl, t, triggerFallback]);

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
  return <div className="sw-timeline-mode">
    <div className="sw-toolbar">
      <p className="sw-muted">{t("studio.player.hint")}</p>
      <button type="button" className="sw-button" onClick={() => setLayout((value) => value === "right" ? "bottom" : "right")}>
        {layout === "right" ? <ArrowDown size={14} /> : <ArrowRight size={14} />}{t(layout === "right" ? "studio.player.layoutBottom" : "studio.player.layoutRight")}
      </button>
    </div>
    <div className={`sw-player-layout ${layout}`}>
      <div className="sw-player-column">
        <div className="sw-video-stage">
          {(loadingPlayback || fallback) && <div className="sw-compat-panel" aria-live="polite">
            <strong>{t(loadingPlayback ? "studio.player.loadingInfo" : "studio.player.fallbackTitle")}</strong>
            {!loadingPlayback && playback && !playback.webviewCompatible && <p>{t("studio.player.compatReason", { codec: playback.codec, pixFmt: playback.pixFmt || t("studio.noData") })}</p>}
            {proxyProgress?.stage === "error" && <p className="sw-error" role="alert">{t("studio.player.proxyFailed", { message: proxyProgress.message })}</p>}
            <div className="sw-actions">
              {!fallback && <button type="button" className="sw-button" onClick={() => { if (playbackRef.current) applyInfo(playbackRef.current); }}>{t("studio.player.liveRetry")}</button>}
              {!playback?.proxyReady && <button type="button" className="sw-button sw-primary" disabled={loadingPlayback || generating} onClick={() => void requestProxy()}>{t(generating ? "studio.player.caching" : "studio.player.generateProxy", { percent: Math.round(proxyProgress?.percent ?? 0) })}</button>}
              <button type="button" className="sw-button" onClick={() => void openFile(video.filePath)}><ExternalLink size={14} />{t("studio.player.openSystem")}</button>
            </div>
          </div>}
          <div className="sw-video-wrap">
            {showVideo ? <video key={activeUrl} ref={player} src={activeUrl} controls={!liveMode} playsInline preload="auto"
              onLoadedMetadata={(event) => {
                const element = event.currentTarget;
                if (playerMode === "probe") return;
                if (element.videoWidth === 0 || element.videoHeight === 0) { triggerFallback(t("studio.player.zeroDimensions")); return; }
                element.playbackRate = speed;
                if (liveMode) {
                  setMediaError("");
                  setMediaReady(true);
                  if (active && resume.current.play) void play();
                } else {
                  const total = element.duration;
                  if (Number.isFinite(total) && total > 0) setDuration(total);
                  element.currentTime = clampTime(resume.current.sec, Number.isFinite(total) ? total : duration);
                  setCurrentTime(element.currentTime);
                  setMediaError("");
                  applyRequest();
                  if (active && resume.current.play) void play();
                }
              }}
              onLoadedData={(event) => {
                const element = event.currentTarget;
                if (playerMode === "probe") {
                  if (element.videoWidth > 0 && element.videoHeight > 0) {
                    const key = `${playback?.codec}:${playback?.pixFmt}`;
                    if (probeTimer.current) { window.clearTimeout(probeTimer.current); probeTimer.current = undefined; }
                    sessionNativeSupport.set(key, true);
                    setPlayerMode("native");
                  }
                  return;
                }
                if (element.videoWidth === 0 || element.videoHeight === 0) { triggerFallback(t("studio.player.zeroDimensions")); return; }
                switching.current = false;
                setMediaReady(true);
              }}
              onCanPlay={(event) => {
                const element = event.currentTarget;
                if (playerMode === "probe") {
                  if (element.videoWidth > 0 && element.videoHeight > 0) {
                    const key = `${playback?.codec}:${playback?.pixFmt}`;
                    if (probeTimer.current) { window.clearTimeout(probeTimer.current); probeTimer.current = undefined; }
                    sessionNativeSupport.set(key, true);
                    setPlayerMode("native");
                  }
                  return;
                }
                if (element.videoWidth === 0 || element.videoHeight === 0) { triggerFallback(t("studio.player.zeroDimensions")); return; }
                switching.current = false;
                setMediaReady(true);
              }}
              onWaiting={() => setMediaReady(false)}
              onTimeUpdate={(event) => {
                const element = event.currentTarget;
                if (element.readyState < 1) return;
                if (liveMode) setCurrentTime(Math.min(duration > 0 ? duration : Number.MAX_SAFE_INTEGER, streamOffsetSec + element.currentTime));
                else setCurrentTime(element.currentTime);
              }}
              onSeeking={(event) => {
                if (liveMode) return;
                resume.current.sec = event.currentTarget.currentTime;
                setCurrentTime(event.currentTarget.currentTime);
              }}
              onPlay={() => { resume.current.play = true; setPlaying(true); }}
              onPause={() => { if (!switching.current) resume.current.play = false; setPlaying(false); }}
              onEnded={(event) => {
                if (liveMode) {
                  const effective = Math.min(duration > 0 ? duration : Number.MAX_SAFE_INTEGER, streamOffsetSec + event.currentTarget.currentTime);
                  if (duration > 0 && effective < duration - 0.5) {
                    // The stream hit the file tail region early: continue from where it stopped.
                    setStreamOffsetSec(effective);
                    setLiveGen((value) => value + 1);
                  } else {
                    resume.current.play = false;
                    setPlaying(false);
                  }
                  return;
                }
                resume.current.play = false;
                setPlaying(false);
              }}
              onRateChange={(event) => setSpeed(event.currentTarget.playbackRate)}
              onError={(event) => {
                if (event.currentTarget !== player.current) return;
                if (playerMode === "probe") {
                  const key = `${playback?.codec}:${playback?.pixFmt}`;
                  if (probeTimer.current) { window.clearTimeout(probeTimer.current); probeTimer.current = undefined; }
                  sessionNativeSupport.set(key, false);
                  setMediaError("");
                  enterMode("live", `${playback?.liveUrlTemplate ?? ""}&start=0&gen=${liveGen + 1}`);
                  setLiveGen((value) => value + 1);
                  setStreamOffsetSec(0);
                  return;
                }
                if (playerMode === "live") {
                  setMediaError(t("studio.player.liveFailed", { message: mediaError || t("studio.player.mediaError") }));
                  setFallback(true);
                  return;
                }
                triggerFallback(t("studio.player.mediaError"));
              }}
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
              {playerMode === "probe" && <span className="sw-hud-live">{t("studio.player.probeNative")}</span>}
              {liveMode && <span className="sw-hud-live"><Zap size={11} aria-hidden="true" />{t("studio.player.liveBadge", { hw: hwLabel })}</span>}
              {currentStory && <span className="sw-hud-story">{t("studio.player.current", { title: currentStory.title })}</span>}
              <span>{t("studio.player.time", { current: clock(currentTime), total: clock(duration) })}</span>
            </div>
          </div>
          {!showVideo && previewFrames.length > 0 && <p className="sw-frame-hint">{t("studio.player.galleryHint")}</p>}
          {mediaError && <div className="sw-alert" role="alert">{mediaError}</div>}
          <div className="sw-player-controls">
            {liveMode && <div className="sw-live-status">
              <Zap size={12} aria-hidden="true" />
              <span className="sw-mono">{t("studio.player.liveBadge", { hw: hwLabel })}</span>
              {generating
                ? <><span className="sw-muted">{t("studio.player.caching", { percent: Math.round(proxyProgress?.percent ?? 0) })}</span><button type="button" className="sw-button sw-small" onClick={() => void cancelProxy()}>{t("studio.player.cancelCache")}</button></>
                : !playback?.proxyReady && <button type="button" className="sw-button sw-small" onClick={() => void requestProxy()}>{t("studio.player.cacheLocal")}</button>}
              <button type="button" className="sw-button sw-small" onClick={() => void openFile(video.filePath)}><ExternalLink size={12} />{t("studio.player.openSystem")}</button>
            </div>}
            <div className="sw-toolbar sw-controls-row">
              <div className="sw-actions">
                <button type="button" className="sw-button sw-primary" onClick={togglePlay} disabled={!showVideo || duration <= 0}>{playing ? <Pause size={14} /> : <Play size={14} />}{t(playing ? "studio.player.pause" : "studio.player.play")}</button>
                {[-10, -5, 5, 10].map((seconds) => <button type="button" key={seconds} className="sw-button sw-small" aria-label={t("studio.player.skip", { seconds })} disabled={duration <= 0} onClick={() => localSeek(currentTime + seconds)}>{seconds > 0 ? "+" : ""}{seconds}</button>)}
                <label className="sw-speed"><span className="sw-sr-only">{t("studio.player.speed")}</span><select value={speed} onChange={(event) => setSpeed(Number(event.target.value))}>
                  {Array.from(new Set([0.5, 1, 1.5, 2, 3, speed])).sort((a, b) => a - b).map((rate) => <option key={rate} value={rate}>{t("studio.player.rate", { rate })}</option>)}
                </select></label>
              </div>
              <button type="button" className="sw-button sw-violet" disabled={Boolean(busy) || duration <= 0 || !video.overview} title={!video.overview ? t("studio.player.markNeedsOverview") : undefined} onClick={() => void markDetail()}><Plus size={14} />{t("studio.player.markDetail")}</button>
              <button type="button" className="sw-button" disabled={Boolean(busy) || duration <= 0} onClick={() => setClipEditorOpen(true)}><Scissors size={14} />{t("studio.player.clip")}</button>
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
        {clipEditorOpen && <dialog ref={clipDialog} className="sw-dialog sw-clip-dialog" aria-labelledby="sw-clip-title" onCancel={(event) => { event.preventDefault(); if (!busy) setClipEditorOpen(false); }}>
          <div className="sw-dialog-inner">
            <div className="sw-card-header"><h3 id="sw-clip-title">{t("studio.player.clipTitle")}</h3><button type="button" className="sw-icon-button" aria-label={t("studio.close")} disabled={Boolean(busy)} onClick={() => setClipEditorOpen(false)}><X size={16} /></button></div>
            <form className="sw-clip-form" onSubmit={(event) => { event.preventDefault(); if (!clipValid) { setClipError(t("studio.player.clipInvalid")); return; } setClipError(""); void exportClip(clipStart, clipEnd, clipLabel.trim() || t("studio.player.clipDefault", { time: clock(clipStart) })).then(() => setClipEditorOpen(false)); }}>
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
        </dialog>}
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
