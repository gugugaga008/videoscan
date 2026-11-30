import { memo, useMemo, useRef, useState, type MouseEvent } from "react";
import { Clapperboard, FolderOpen, MoreHorizontal, Play, Plus, Star, Trash2, ArrowRightLeft, Film } from "lucide-react";
import { api } from "../../api";
import { useI18n } from "../../i18n";
import { collectVideoTags, fmtClock, videoCost, videoTitle, type VideoRecord } from "../../types";
import { ContextMenu, type MenuItem } from "./ContextMenu";
import { StatusBadge } from "./UI";

export interface VideoActions {
  onOpen: (video: VideoRecord, initialSeek?: number) => void;
  onStar: (video: VideoRecord) => void;
  onEnqueue: (video: VideoRecord) => void;
  onMove: (video: VideoRecord) => void;
  onDelete: (video: VideoRecord) => void;
  onError: (error: unknown) => void;
}
export const VideoCard = memo(function VideoCard({ video, actions, selected, onSelect, list = false }: {
  video: VideoRecord; actions: VideoActions; selected?: boolean; onSelect?: (selected: boolean) => void; list?: boolean;
}) {
  const { t } = useI18n();
  const [ratio, setRatio] = useState<number | null>(null);
  const [menu, setMenu] = useState<{ x: number; y: number } | null>(null);
  const [failedPath, setFailedPath] = useState("");
  const loaded = useRef(false);
  const frames = useMemo(() => {
    const source = video.extraction?.frames ?? [];
    if (source.length <= 12) return source;
    return Array.from({ length: 12 }, (_, index) => source[Math.round(index * (source.length - 1) / 11)]);
  }, [video.extraction]);
  const currentFrame = ratio !== null && frames.length ? frames[Math.min(frames.length - 1, Math.floor(ratio * frames.length))] : null;
  const cover = video.coverPath || video.extraction?.coverPath || frames[0]?.path || "";
  const imagePath = currentFrame?.path || cover;
  const title = videoTitle(video);
  const tags = useMemo(() => collectVideoTags(video), [video]);
  const prefetch = () => {
    if (loaded.current || !frames.length) return;
    loaded.current = true;
    frames.forEach(frame => { const image = new Image(); image.src = api.assetUrl(frame.path); });
  };
  const scrub = (event: MouseEvent<HTMLDivElement>) => {
    if (!frames.length) return;
    prefetch();
    const rect = event.currentTarget.getBoundingClientRect();
    setRatio(Math.max(0, Math.min(.99999, (event.clientX - rect.left) / rect.width)));
  };
  const items: MenuItem[] = [
    { label: t("video.enqueue"), icon: <Plus size={15}/>, onClick: () => actions.onEnqueue(video) },
    { label: t("library.moveTo"), icon: <ArrowRightLeft size={15}/>, onClick: () => actions.onMove(video) },
    { label: t(video.starred ? "video.unfavorite" : "video.favorite"), icon: <Star size={15}/>, onClick: () => actions.onStar(video) },
    { label: t("video.openFile"), icon: <Play size={15}/>, onClick: () => { void api.openInOs(video.filePath).catch(actions.onError); } },
    { label: t("video.openOutput"), icon: <FolderOpen size={15}/>, disabled: !video.outputDir, onClick: () => { void api.openInOs(video.outputDir).catch(actions.onError); } },
    { label: t("common.delete"), icon: <Trash2 size={15}/>, danger: true, onClick: () => actions.onDelete(video) },
  ];
  return <article className={`vcard ${list ? "vcard-list" : ""} ${selected ? "is-selected" : ""}`} onContextMenu={event => { event.preventDefault(); setMenu({ x: event.clientX, y: event.clientY }); }}>
    <div className="vcard-thumb" onMouseMove={scrub} onMouseLeave={() => setRatio(null)} onClick={() => actions.onOpen(video)}>
      {imagePath && failedPath !== imagePath ? <img loading="lazy" decoding="async" src={api.assetUrl(imagePath)} alt={title} onError={() => setFailedPath(imagePath)}/> : <div className="video-placeholder"><Film size={38} strokeWidth={1}/><span>{video.filename.split(".").at(-1)?.toUpperCase()}</span></div>}
      <span className="scrub-hint">{t(frames.length ? "video.scrub" : "video.noPreview")}</span>
      <span className="duration-chip mono">{currentFrame ? `${fmtClock(currentFrame.timestamp)} / ` : ""}{fmtClock(video.meta?.duration ?? 0)}</span>
      {frames.length > 0 && <div className={`scrub-bar ${ratio !== null ? "visible" : ""}`}><div className="scrub-fill" style={{ width: `${(ratio ?? 0) * 100}%` }}/></div>}
      <span className="video-play"><Play size={19} fill="currentColor"/></span>
    </div>
    {onSelect && <label className={`video-select ${selected ? "checked" : ""}`} title={t("video.select")}><input type="checkbox" checked={!!selected} onChange={event => onSelect(event.target.checked)} aria-label={t("video.select")}/></label>}
    <div className="vcard-body">
      <div className="vcard-heading"><button className="vcard-title" title={title} onClick={() => actions.onOpen(video)}>{title}</button><button className={`icon-btn video-star ${video.starred ? "starred" : ""}`} title={t(video.starred ? "video.unfavorite" : "video.favorite")} onClick={() => actions.onStar(video)}><Star size={15} fill={video.starred ? "currentColor" : "none"}/></button></div>
      <p className="vcard-desc">{video.enriched?.enrichedSummary || video.overview?.overallSummary || t("video.noSummary")}</p>
      <div className="vcard-tags tag-row">{tags.slice(0, 3).map(tag => <span className="tag-pill" key={tag}>#{tag}</span>)}{tags.length > 3 && <span className="text-dim small">+{tags.length - 3}</span>}</div>
      <div className="vcard-foot"><StatusBadge status={video.status}/><span className="mono text-dim small">{t("video.cost", { cost: videoCost(video).toFixed(3) })}</span><button className="icon-btn" aria-label={t("common.more")} onClick={event => { const rect = event.currentTarget.getBoundingClientRect(); setMenu({ x: rect.right - 210, y: rect.bottom + 4 }); }}><MoreHorizontal size={17}/></button></div>
    </div>
    {menu && <ContextMenu {...menu} items={items} onClose={() => setMenu(null)}/>}
  </article>;
});

export function VideoCollection({ videos, actions, list, selected, onSelect }: {
  videos: VideoRecord[]; actions: VideoActions; list?: boolean; selected?: Set<string>; onSelect?: (id: string, selected: boolean) => void;
}) {
  return <div className={list ? "video-list-view" : "video-grid"}>{videos.map(video => <VideoCard key={video.id} video={video} actions={actions} list={list} selected={selected?.has(video.id)} onSelect={onSelect ? value => onSelect(video.id, value) : undefined}/>)}</div>;
}

export const VideoEmptyIcon = Clapperboard;
