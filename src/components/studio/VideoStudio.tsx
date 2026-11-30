import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { save } from "@tauri-apps/plugin-dialog";
import { openPath } from "@tauri-apps/plugin-opener";
import { ArrowLeft, Download, ExternalLink, FolderOpen, RefreshCw, X } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useI18n } from "../../i18n";
import type { PipelineProgressEvent, QueueSnapshot, VideoRecord } from "../../types";
import { AskVideoMode } from "./AskVideoMode";
import { StudioContext, type StudioContextValue, type StudioImage } from "./context";
import { FrameGalleryMode } from "./FrameGalleryMode";
import { studioMessages } from "./messages";
import type { ExportedClip, PerformAction, SeekRequest, StudioMode, StudioVideo, TaskKind } from "./model";
import { OverviewReportMode } from "./OverviewReportMode";
import { ProcessInspectorMode } from "./ProcessInspectorMode";
import { StudioLightbox } from "./shared";
import { TimelinePlayerMode } from "./TimelinePlayerMode";
import { clock, imageName, isInputTarget, numberText, totalUsage, validRange } from "./utils";
import "./studio.css";

export interface VideoStudioProps {
  video: VideoRecord;
  onBack: () => void;
  onRefresh: () => Promise<void>;
  onNotify: (message: string) => void;
  initialSeek?: number;
}

const modes: StudioMode[] = ["timeline", "overview", "process", "gallery", "ask"];
const knownStatuses = new Set(["idle", "queued", "extracting", "extracted", "overviewing", "overview_done", "detailing", "enriching", "completed", "error", "failed", "paused", "cancelled", "running"]);

export function VideoStudio(props: VideoStudioProps) {
  return <VideoStudioSession key={props.video.id} {...props} />;
}

function VideoStudioSession({ video: inputVideo, onBack, onRefresh, onNotify, initialSeek }: VideoStudioProps) {
  const { t } = useI18n(studioMessages);
  const [video, setVideo] = useState<StudioVideo>(inputVideo);
  const [mode, setMode] = useState<StudioMode>("timeline");
  const [visited, setVisited] = useState<Set<StudioMode>>(() => new Set(["timeline"]));
  const [busy, setBusy] = useState<string | null>(null);
  const busyRef = useRef(false);
  const alive = useRef(true);
  const [error, setError] = useState("");
  const [progress, setProgress] = useState<PipelineProgressEvent | null>(null);
  const [currentTime, setCurrentTime] = useState(initialSeek ?? 0);
  const sequence = useRef(0);
  const [seekRequest, setSeekRequest] = useState<SeekRequest | null>(initialSeek === undefined ? null : { sec: initialSeek, sequence: 0, play: true });
  const [lightbox, setLightbox] = useState<{ images: StudioImage[]; index: number } | null>(null);

  useEffect(() => { setVideo(inputVideo); }, [inputVideo]);
  useEffect(() => {
    alive.current = true;
    return () => { alive.current = false; };
  }, []);

  const switchMode = useCallback((next: StudioMode) => {
    setMode(next);
    setVisited((previous) => previous.has(next) ? previous : new Set([...previous, next]));
  }, []);

  const seek = useCallback((sec: number, play = true) => {
    switchMode("timeline");
    setSeekRequest({ sec: Math.max(0, Number.isFinite(sec) ? sec : 0), sequence: ++sequence.current, play });
  }, [switchMode]);

  const lastInitialSeek = useRef(initialSeek);
  useEffect(() => {
    if (initialSeek !== undefined && initialSeek !== lastInitialSeek.current) seek(initialSeek);
    lastInitialSeek.current = initialSeek;
  }, [initialSeek, seek]);

  const refresh = useCallback(async () => {
    try {
      const fresh = await invoke<VideoRecord | null>("get_video", { videoId: inputVideo.id });
      if (fresh && alive.current) setVideo(fresh);
      await onRefresh();
    } catch (cause) {
      if (alive.current) setError(t("studio.refreshError", { message: String(cause) }));
    }
  }, [inputVideo.id, onRefresh, t]);

  const perform: PerformAction = useCallback(async (key, task, successMessage) => {
    if (busyRef.current) return { ok: false };
    busyRef.current = true;
    setBusy(key);
    setError("");
    try {
      const value = await task();
      if (successMessage) onNotify(successMessage);
      return { ok: true, value };
    } catch (cause) {
      const message = t("studio.error", { message: String(cause) });
      if (alive.current) setError(message);
      onNotify(message);
      return { ok: false };
    } finally {
      busyRef.current = false;
      if (alive.current) setBusy(null);
    }
  }, [onNotify, t]);

  // Refresh only this asset on committed products or state transitions, never per SSE token.
  useEffect(() => {
    let disposed = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let signature="";
    const unlisten: UnlistenFn[] = [];
    const schedule = () => {
      if (timer || disposed) return;
      timer = setTimeout(() => {
        timer = undefined;
        void invoke<VideoRecord|null>("get_video",{videoId:inputVideo.id}).then(record=>{if(!disposed&&record)setVideo(record);}).catch(cause=>{if(!disposed)setError(t("studio.refreshError",{message:String(cause)}));});
      }, 400);
    };
    const subscriptions = [
      listen<PipelineProgressEvent>("pipeline-progress", (event) => {
        if (event.payload.videoId !== inputVideo.id || event.payload.streamChunk) return;
        setProgress(event.payload);
        if(["extract_committed","done"].includes(event.payload.stage)||event.payload.level==="error")schedule();
      }),
      listen<QueueSnapshot>("queue-updated", event=>{
        const next=event.payload.tasks.filter(task=>task.videoId===inputVideo.id).map(task=>`${task.id}:${task.status}:${task.currentStage}`).join("|");
        if(signature!==next){signature=next;schedule();}
      }),
    ];
    for (const subscription of subscriptions) {
      void subscription.then((stop) => disposed ? stop() : unlisten.push(stop)).catch((cause) => {
        if (!disposed) setError(t("studio.error", { message: String(cause) }));
      });
    }
    return () => { disposed = true; if (timer) clearTimeout(timer); unlisten.forEach((stop) => stop()); };
  }, [inputVideo.id, t]);

  useEffect(() => {
    const handleKey = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.altKey || event.ctrlKey || event.metaKey || event.isComposing
        || isInputTarget(event.target, false) || document.querySelector("dialog[open], [role='dialog'][aria-modal='true']")) return;
      const index = Number(event.key) - 1;
      if (/^[1-5]$/.test(event.key)) {
        event.preventDefault();
        switchMode(modes[index]);
      }
    };
    window.addEventListener("keydown", handleKey);
    return () => window.removeEventListener("keydown", handleKey);
  }, [switchMode]);

  const enqueue = useCallback(async (taskKind: TaskKind) => {
    const result = await perform(`queue-${taskKind}`, async () => {
      await invoke("enqueue_tasks", { videoIds: [video.id], taskKind, restart: true });
      await refresh();
    }, t("studio.queued"));
    return result.ok;
  }, [perform, refresh, t, video.id]);

  const exportClip = useCallback(async (startSec: number, endSec: number, label: string) => {
    if (!validRange(startSec, endSec, video.meta?.duration ?? 0)) {
      onNotify(t("studio.player.clipInvalid"));
      return null;
    }
    const result = await perform("export-clip", async () => {
      const clip = await invoke<ExportedClip>("export_video_clip", { videoId: video.id, startSec, endSec, label });
      onNotify(t("studio.exported", { path: clip.path || video.outputDir }));
      await refresh();
      return clip;
    });
    return result.ok ? result.value : null;
  }, [onNotify, perform, refresh, t, video.id, video.meta?.duration, video.outputDir]);

  const exportReport = useCallback(async (format: "md" | "json") => {
    await perform(`export-${format}`, async () => {
      const destPath = await save({
        title: t("studio.exportReportTitle"),
        defaultPath: `${video.filename.replace(/\.[^.]+$/, "")}_report.${format}`,
        filters: [{ name: t(format === "md" ? "studio.markdownFile" : "studio.jsonFile"), extensions: [format] }],
      });
      if (!destPath) return;
      const path = await invoke<string>(format === "md" ? "export_markdown_report" : "export_json_report", { videoId: video.id, destPath });
      onNotify(t("studio.exported", { path }));
    });
  }, [onNotify, perform, t, video.filename, video.id]);

  const copyMarkdown = useCallback(async () => {
    await perform("copy-markdown", async () => {
      const markdown = await invoke<string>("get_markdown_report", { videoId: video.id });
      await navigator.clipboard.writeText(markdown);
    }, t("studio.copied"));
  }, [perform, t, video.id]);

  const openFile = useCallback(async (path: string) => {
    await perform("open-file", () => openPath(path));
  }, [perform]);

  const saveImage = useCallback(async (framePath: string) => {
    await perform("save-image", async () => {
      const extension = imageName(framePath).split(".").pop()?.toLowerCase() || "jpg";
      const destPath = await save({ title: t("studio.saveImageTitle"), defaultPath: imageName(framePath), filters: [{ name: t("studio.imageFile"), extensions: [extension] }] });
      if (!destPath) return;
      const path = await invoke<string>("save_frame_image", { videoId: video.id, framePath, destPath });
      onNotify(t("studio.exported", { path }));
    });
  }, [onNotify, perform, t, video.id]);

  const setCover = useCallback(async (framePath: string) => {
    await perform("set-cover", async () => {
      const next = await invoke<VideoRecord>("set_video_cover", { videoId: video.id, framePath });
      if (alive.current) setVideo(next);
      await refresh();
    }, t("studio.gallery.coverSaved"));
  }, [perform, refresh, t, video.id]);

  const context = useMemo<StudioContextValue>(() => ({
    video, busy, perform, replaceVideo: setVideo, refresh, enqueue, seek, seekRequest, currentTime,
    setCurrentTime, showImages: (images, index = 0) => { if (images.length) setLightbox({ images, index }); },
    exportClip, exportReport, copyMarkdown, openFile, saveImage, setCover, notify: onNotify,
  }), [video, busy, perform, refresh, enqueue, seek, seekRequest, currentTime, exportClip, exportReport, copyMarkdown, openFile, saveImage, setCover, onNotify]);
  const usage = totalUsage(video);
  const statusLabel = knownStatuses.has(video.status) ? t(`studio.status.${video.status}`) : t("studio.status.unknown", { status: video.status });
  const processing = ["extracting", "overviewing", "detailing", "enriching", "running"].includes(video.status);

  return <StudioContext.Provider value={context}>
    <div className="video-studio" aria-label={t("studio.title")}>
      <header className="sw-topbar">
        <div className="sw-topbar-heading">
          <button type="button" className="sw-button" onClick={onBack}><ArrowLeft size={14} />{t("studio.back")}</button>
          <div className="sw-video-heading"><h2 title={video.overview?.title || video.filename}>{video.overview?.title || video.filename}</h2>
            <div className="sw-meta"><span title={video.filePath}>{video.filename}</span>{video.meta && <><span>{clock(video.meta.duration)}</span><span>{video.meta.width}×{video.meta.height}</span></>}
              {usage.tokens > 0 && <span>{t("studio.tokens", { count: usage.tokens.toLocaleString() })}</span>}
              {usage.cost !== undefined && <span>{t("studio.cost", { cost: numberText(usage.cost, 3) })}</span>}
            </div>
          </div>
          <span className={`sw-badge ${processing ? "sw-violet" : video.status === "completed" ? "sw-green" : ""}`}>{statusLabel}</span>
        </div>
        <div className="sw-actions">
          <button type="button" className="sw-icon-button" title={t("studio.openSource")} aria-label={t("studio.openSource")} disabled={Boolean(busy)} onClick={() => void openFile(video.filePath)}><ExternalLink size={15} /></button>
          <button type="button" className="sw-icon-button" title={t("studio.openOutput")} aria-label={t("studio.openOutput")} disabled={Boolean(busy) || !video.outputDir} onClick={() => void openFile(video.outputDir)}><FolderOpen size={15} /></button>
          <button type="button" className="sw-icon-button" title={t("studio.refresh")} aria-label={t("studio.refresh")} disabled={Boolean(busy)} onClick={() => void perform("refresh", refresh)}><RefreshCw size={15} className={busy === "refresh" ? "sw-spin" : ""} /></button>
          <button type="button" className="sw-button" disabled={Boolean(busy) || !video.overview} onClick={() => void exportReport("md")}><Download size={14} />{t("studio.exportMarkdown")}</button>
          <button type="button" className="sw-button sw-primary" disabled={Boolean(busy) || processing} onClick={() => void enqueue("full")}><RefreshCw size={14} />{t("studio.rerun")}</button>
        </div>
      </header>
      <nav className="sw-modebar" aria-label={t("studio.title")}>
        <div className="sw-mode-tabs" role="tablist">{modes.map((item, index) => <button type="button" key={item} id={`sw-tab-${item}`} role="tab" aria-selected={mode === item} aria-controls={`sw-panel-${item}`} className={`sw-mode-tab ${mode === item ? "active" : ""}`} title={t("studio.shortcut", { key: index + 1 })} onClick={() => switchMode(item)}>
          <kbd>{index + 1}</kbd>{t(`studio.mode.${item}`)}
        </button>)}</div>
        {busy && <span className="sw-muted" role="status">{t("studio.working")}</span>}
      </nav>
      {(error || video.errorMessage) && <div className="sw-alert" role="alert"><span>{error || video.errorMessage}</span>{error && <button type="button" className="sw-icon-button" aria-label={t("studio.dismiss")} onClick={() => setError("")}><X size={14} /></button>}</div>}
      {processing && progress && <div className="sw-progress-strip" role="status"><progress max={1} value={Math.max(0, Math.min(1, progress.progress))} /><span>{progress.message}</span></div>}
      <div className={`sw-content ${mode === "ask" ? "sw-content-chat" : mode === "timeline" ? "sw-content-player" : ""}`}>
        {modes.map((item) => <div key={item} role="tabpanel" id={`sw-panel-${item}`} aria-labelledby={`sw-tab-${item}`} hidden={mode !== item} className="sw-panel">
          {visited.has(item) && <>
            {item === "timeline" && <TimelinePlayerMode active={mode === "timeline"} />}
            {item === "overview" && <OverviewReportMode />}
            {item === "process" && <ProcessInspectorMode />}
            {item === "gallery" && <FrameGalleryMode />}
            {item === "ask" && <AskVideoMode active={mode === "ask"} />}
          </>}
        </div>)}
      </div>
      {lightbox && <StudioLightbox images={lightbox.images} initialIndex={lightbox.index} onClose={() => setLightbox(null)} />}
    </div>
  </StudioContext.Provider>;
}

export default VideoStudio;
