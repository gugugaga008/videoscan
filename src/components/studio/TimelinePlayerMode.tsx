import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { ArrowDown, ArrowRight, Pause, Play, Plus, Scissors } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState, type PointerEvent } from "react";
import { useI18n } from "../../i18n";
import type { DetailSegment, VideoRecord } from "../../types";
import { useStudio } from "./context";
import { studioMessages } from "./messages";
import type { StoryItem } from "./model";
import { EmptyStudio } from "./shared";
import { activeStory, clampTime, clock, isInputTarget, numberText, parseTime, storyItems, validRange } from "./utils";

export function TimelinePlayerMode({ active = true }: { active?: boolean }) {
  const { t } = useI18n(studioMessages);
  const { video, busy, seekRequest, currentTime, setCurrentTime, perform, replaceVideo, refresh, exportClip, enqueue, notify } = useStudio();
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

  const play = useCallback(async () => {
    if (!player.current) return;
    try { await player.current.play(); }
    catch (cause) { setMediaError(t("studio.player.playFailed", { message: String(cause) })); }
  }, [t]);

  const localSeek = useCallback((sec: number, autoplay = false) => {
    const element = player.current;
    if (!element || !Number.isFinite(sec)) return;
    const total = Number.isFinite(element.duration) ? element.duration : duration;
    const position = clampTime(sec, total);
    if (element.readyState >= 1) element.currentTime = position;
    setCurrentTime(position);
    if (autoplay) void play();
  }, [duration, play, setCurrentTime]);

  const applyRequest = useCallback(() => {
    if (!active || !seekRequest || appliedSeek.current === seekRequest.sequence || !player.current || player.current.readyState < 1) return;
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
        || isInputTarget(event.target) || document.querySelector("dialog[open]")) return;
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
          <div className="sw-video-wrap">
            <video ref={player} src={convertFileSrc(video.filePath)} controls playsInline preload="metadata"
              poster={video.coverPath || video.extraction?.coverPath ? convertFileSrc(video.coverPath || video.extraction?.coverPath || "") : undefined}
              onLoadedMetadata={(event) => {
                const total = event.currentTarget.duration;
                if (Number.isFinite(total) && total > 0) setDuration(total);
                event.currentTarget.playbackRate = speed;
                setMediaError("");
                applyRequest();
              }}
              onTimeUpdate={(event) => setCurrentTime(event.currentTarget.currentTime)}
              onSeeking={(event) => setCurrentTime(event.currentTarget.currentTime)}
              onPlay={() => setPlaying(true)} onPause={() => setPlaying(false)} onEnded={() => setPlaying(false)}
              onRateChange={(event) => setSpeed(event.currentTarget.playbackRate)}
              onError={() => setMediaError(t("studio.player.mediaError"))}
              aria-label={video.overview?.title || video.filename} />
            <div className="sw-player-hud">
              {currentStory && <span className="sw-hud-story">{t("studio.player.current", { title: currentStory.title })}</span>}
              <span>{t("studio.player.time", { current: clock(currentTime), total: clock(duration) })}</span>
            </div>
          </div>
          {mediaError && <div className="sw-alert" role="alert">{mediaError}</div>}
          <div className="sw-player-controls">
            <div className="sw-toolbar sw-controls-row">
              <div className="sw-actions">
                <button type="button" className="sw-button sw-primary" onClick={togglePlay} disabled={duration <= 0}>{playing ? <Pause size={14} /> : <Play size={14} />}{t(playing ? "studio.player.pause" : "studio.player.play")}</button>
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
