import { Download, ImagePlus, Play, ZoomIn } from "lucide-react";
import { useMemo, useState } from "react";
import { useI18n } from "../../i18n";
import type { FrameItem } from "../../types";
import { useStudio } from "./context";
import { studioMessages } from "./messages";
import type { StudioVideo } from "./model";
import { AssetImage, EmptyStudio } from "./shared";
import { clock, frameRejectionKey, numberText } from "./utils";

type FrameFilter = "all" | "hot" | "detail" | "rejected";
interface GalleryFrame { frame: FrameItem; detail: boolean; rejected: boolean; hot: boolean }

export function collectFrames(video: StudioVideo): GalleryFrame[] {
  const byPath = new Map<string, GalleryFrame>();
  const add = (frame: FrameItem, detail: boolean, rejected: boolean) => {
    const previous = byPath.get(frame.path);
    byPath.set(frame.path, { frame, detail: detail || Boolean(previous?.detail), rejected: rejected || Boolean(previous?.rejected), hot: frame.kind === "hot" || Boolean(previous?.hot) });
  };
  for (const frame of video.extraction?.frames ?? []) add(frame, false, false);
  for (const detail of video.detailResults) for (const frame of detail.frames) add(frame, true, false);
  for (const frame of video.extraction?.rejectedFrames ?? []) add(frame, false, true);
  return Array.from(byPath.values()).sort((a, b) => a.frame.timestamp - b.frame.timestamp || a.frame.index - b.frame.index);
}

function matches(item: GalleryFrame, filter: FrameFilter) {
  return filter === "all" || (filter === "hot" ? item.hot && !item.rejected : item[filter]);
}

export function FrameGalleryMode() {
  const { t } = useI18n(studioMessages);
  const { video, busy, enqueue, showImages, seek, saveImage, setCover } = useStudio();
  const [filter, setFilter] = useState<FrameFilter>("all");
  const frames = useMemo(() => collectFrames(video), [video]);
  const filtered = useMemo(() => frames.filter((item) => matches(item, filter)), [frames, filter]);
  const caption = (item: GalleryFrame) => `${clock(item.frame.timestamp)} · ${t(item.rejected ? frameRejectionKey(item.frame) : item.detail ? "studio.gallery.detail" : item.hot ? "studio.gallery.hot" : item.frame.kind === "cold" ? "studio.gallery.cold" : "studio.gallery.normal")}`;
  const open = (index: number) => showImages(filtered.map((item) => ({ path: item.frame.path, caption: caption(item), frame: item.frame })), index);

  return <div className="sw-gallery">
    <div className="sw-toolbar">
      <div className="sw-tags" role="group" aria-label={t("studio.mode.gallery")}>{(["all", "hot", "detail", "rejected"] as const).map((item) => <button type="button" key={item} className={`sw-tag ${filter === item ? "selected" : ""}`} aria-pressed={filter === item} onClick={() => setFilter(item)}>{t(`studio.gallery.${item}`)} <span className="sw-mono">({frames.filter((frame) => matches(frame, item)).length})</span></button>)}</div>
      <p className="sw-muted">{t("studio.gallery.hint")}</p>
    </div>
    {!filtered.length && <EmptyStudio title={t(frames.length ? "studio.noFramesFilter" : "studio.noExtraction")} hint={t(frames.length ? "studio.noFramesFilterHint" : "studio.noExtractionHint")}
      label={t(frames.length && filter !== "all" ? "studio.showAllFrames" : "studio.queue.extract")} disabled={Boolean(busy)} action={() => { if (frames.length && filter !== "all") setFilter("all"); else void enqueue("extract"); }} />}
    <div className="sw-frame-grid">{filtered.map((item, index) => {
      const { frame } = item;
      const isCover = video.coverPath === frame.path;
      return <article className={`sw-frame-card ${item.rejected ? "rejected" : ""}`} key={frame.path}>
        <button type="button" className="sw-frame-image-button" onClick={() => open(index)} aria-label={`${t("studio.gallery.zoom")} · ${caption(item)}`}>
          <AssetImage path={frame.path} alt={caption(item)} />
          <span className="sw-frame-zoom" aria-hidden="true"><ZoomIn size={20} /></span>
          <span className="sw-frame-time sw-mono">{clock(frame.timestamp)}</span>
        </button>
        <div className="sw-frame-meta">
          <div className="sw-toolbar"><strong className="sw-mono">#{String(frame.index).padStart(2, "0")}</strong><span className={`sw-badge ${item.rejected ? "sw-danger" : item.detail ? "sw-violet" : item.hot ? "sw-amber" : ""}`} title={frame.note}>
            {t(item.rejected ? frameRejectionKey(frame) : item.detail ? "studio.gallery.detail" : item.hot ? "studio.gallery.hot" : frame.kind === "cold" ? "studio.gallery.cold" : "studio.gallery.normal")}
          </span></div>
          <div className="sw-frame-quality" title={[t("studio.gallery.luma", { value: numberText(frame.quality.luma) }), t("studio.gallery.contrast", { value: numberText(frame.quality.contrast) }), t("studio.gallery.entropy", { value: numberText(frame.quality.entropy, 2) })].join(" · ")}>
            {t("studio.gallery.sharpness", { value: numberText(frame.quality.sharpness) })}
          </div>
          {isCover && <span className="sw-badge sw-green">{t("studio.gallery.isCover")}</span>}
          <div className="sw-frame-actions">
            <button type="button" className="sw-button sw-small" title={t("studio.player.jump")} aria-label={t("studio.player.jump")} onClick={() => seek(frame.timestamp)}><Play size={12} /></button>
            <button type="button" className="sw-button sw-small" title={t("studio.gallery.save")} aria-label={t("studio.gallery.save")} disabled={Boolean(busy)} onClick={() => void saveImage(frame.path)}><Download size={12} /></button>
            <button type="button" className="sw-button sw-small" disabled={Boolean(busy) || isCover} onClick={() => void setCover(frame.path)}><ImagePlus size={12} />{t("studio.gallery.cover")}</button>
          </div>
        </div>
      </article>;
    })}</div>
  </div>;
}
