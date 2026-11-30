import { invoke } from "@tauri-apps/api/core";
import { Check, Copy, Download, Pencil, Play, Plus, Scissors, X } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { useI18n } from "../../i18n";
import type { VideoRecord } from "../../types";
import { useStudio } from "./context";
import { studioMessages } from "./messages";
import { EmptyStudio, StudioCard } from "./shared";
import { clock, totalUsage, validRange, videoTags } from "./utils";

export function OverviewReportMode() {
  const { t } = useI18n(studioMessages);
  const { video, busy, perform, replaceVideo, refresh, enqueue, seek, exportClip, exportReport, copyMarkdown, openFile, notify } = useStudio();
  const [editing, setEditing] = useState(false);
  const [title, setTitle] = useState(video.overview?.title || video.filename);
  const summary = video.enriched?.enrichedSummary || video.overview?.overallSummary || "";
  const [description, setDescription] = useState(summary);
  const [newTag, setNewTag] = useState("");
  const tags = useMemo(() => videoTags(video), [video]);
  const highlights = video.overview?.highlights ?? [];
  const takeaways = video.enriched?.keyTakeaways.length ? video.enriched.keyTakeaways : video.detailResults.flatMap((detail) => detail.keyDetails);
  const ocr = video.detailResults.flatMap((detail) => detail.visibleText.map((text, index) => ({ id: `${detail.segmentId}-${index}`, sec: detail.startSec, text, endSec: detail.endSec })));
  const usage = totalUsage(video);

  useEffect(() => {
    if (!editing) { setTitle(video.overview?.title || video.filename); setDescription(summary); }
  }, [editing, video.overview?.title, video.filename, summary]);

  const saveDescription = async () => {
    if (!title.trim() || !description.trim()) { notify(t("studio.report.invalidSummary")); return; }
    const result = await perform("save-summary", async () => {
      const next = await invoke<VideoRecord>("update_video_summary", { videoId: video.id, title: title.trim(), enrichedSummary: description.trim() });
      replaceVideo(next);
      await refresh();
    }, t("studio.saved"));
    if (result.ok) setEditing(false);
  };

  const saveTags = async (nextTags: string[]) => {
    const result = await perform("save-tags", async () => {
      const next = await invoke<VideoRecord>("update_video_tags", { videoId: video.id, tags: nextTags });
      replaceVideo(next);
      await refresh();
    }, t("studio.saved"));
    return result.ok;
  };

  const exportHighlights = async () => {
    await perform("export-highlights", async () => {
      for (const highlight of highlights) {
        if (!validRange(highlight.startSec, highlight.endSec, video.meta?.duration ?? 0)) throw new Error(t("studio.player.clipInvalid"));
        await invoke("export_video_clip", { videoId: video.id, startSec: highlight.startSec, endSec: highlight.endSec, label: highlight.title });
      }
      await refresh();
    }, t("studio.exported", { path: video.outputDir }));
  };

  return <div className="sw-report">
    {!video.overview && !summary && <EmptyStudio title={t("studio.noOverview")} hint={t("studio.noOverviewHint")} label={t(video.extraction ? "studio.queue.overview" : "studio.queue.full")} action={() => void enqueue(video.extraction ? "overview" : "full")} disabled={Boolean(busy)} />}
    {(video.overview || summary) && <StudioCard title={t(video.enriched ? "studio.report.final" : "studio.report.initial")} subtitle={[video.overview?.modelUsed, ...Array.from(new Set(video.detailResults.map((item) => item.modelUsed))), usage.tokens ? t("studio.tokens", { count: usage.tokens.toLocaleString() }) : ""].filter(Boolean).join(" · ")} actions={<>
      {!editing && <button type="button" className="sw-button sw-small" onClick={() => setEditing(true)}><Pencil size={13} />{t("studio.edit")}</button>}
      <button type="button" className="sw-button sw-small" disabled={Boolean(busy)} onClick={() => void copyMarkdown()}><Copy size={13} />{t("studio.copyMarkdown")}</button>
    </>}>
      {editing ? <form onSubmit={(event) => { event.preventDefault(); void saveDescription(); }} className="sw-summary-editor">
        <label className="sw-field"><span>{t("studio.report.titleLabel")}</span><input value={title} onChange={(event) => setTitle(event.target.value)} required disabled={Boolean(busy)} /></label>
        <label className="sw-field"><span>{t("studio.report.summaryLabel")}</span><textarea value={description} onChange={(event) => setDescription(event.target.value)} rows={12} required disabled={Boolean(busy)} /></label>
        <div className="sw-toolbar"><p className="sw-muted">{t("studio.report.editHint")}</p><div className="sw-actions">
          <button type="button" className="sw-button" disabled={Boolean(busy)} onClick={() => setEditing(false)}>{t("studio.cancel")}</button>
          <button type="submit" className="sw-button sw-primary" disabled={Boolean(busy) || !title.trim() || !description.trim()}><Check size={14} />{t("studio.save")}</button>
        </div></div>
      </form> : <div className={`sw-prose ${video.enriched ? "sw-enriched-prose" : ""}`}>{summary || t("studio.report.emptySummary")}</div>}
    </StudioCard>}

    <div className="sw-columns">
      <StudioCard title={t("studio.report.tags")}>
        <div className="sw-tags">{tags.map((tag) => <span className="sw-tag selected" key={tag}>#{tag}<button type="button" disabled={Boolean(busy)} aria-label={t("studio.report.removeTag", { tag })} onClick={() => void saveTags(tags.filter((value) => value !== tag))}><X size={12} /></button></span>)}</div>
        {!tags.length && <p className="sw-muted">{t("studio.report.noTags")}</p>}
        <form className="sw-inline-form" onSubmit={(event) => { event.preventDefault(); const value = newTag.trim(); if (!value) return; if (tags.includes(value)) { setNewTag(""); return; } void saveTags([...tags, value]).then((saved) => { if (saved) setNewTag(""); }); }}>
          <input aria-label={t("studio.report.tagPlaceholder")} placeholder={t("studio.report.tagPlaceholder")} value={newTag} onChange={(event) => setNewTag(event.target.value)} disabled={Boolean(busy)} maxLength={100} />
          <button type="submit" className="sw-button sw-soft" disabled={Boolean(busy) || !newTag.trim()}><Plus size={14} />{t("studio.add")}</button>
        </form>
      </StudioCard>
      <StudioCard title={t("studio.report.takeaways")}>
        {takeaways.length ? <ul className="sw-takeaways">{Array.from(new Set(takeaways)).map((item, index) => <li key={index}>{item}</li>)}</ul> : <>
          <p className="sw-muted">{t("studio.report.noTakeaways")}</p>
          <button type="button" className="sw-button sw-small" disabled={Boolean(busy) || !video.overview || !(video.overview.detailSegments.some((segment) => segment.enabled))} onClick={() => void enqueue("detail")}>{t("studio.queue.detail")}</button>
        </>}
      </StudioCard>
    </div>

    <StudioCard title={t("studio.report.ocr")} subtitle={ocr.length ? t("studio.report.ocrRange") : undefined}>
      {ocr.length ? <div className="sw-ocr-list">{ocr.map((item) => <button type="button" className="sw-citation sw-ocr-item" key={item.id} title={`${clock(item.sec)}–${clock(item.endSec)} · ${t("studio.report.ocrRange")}`} onClick={() => seek(item.sec)}><span className="sw-mono">[{clock(item.sec)}]</span><span>{item.text}</span></button>)}</div>
        : <p className="sw-muted">{t(video.detailResults.length ? "studio.report.noOcr" : "studio.noDetailsHint")}</p>}
    </StudioCard>

    <StudioCard title={t("studio.report.highlights")} actions={highlights.length > 0 && <button type="button" className="sw-button sw-amber sw-small" disabled={Boolean(busy)} onClick={() => void exportHighlights()}><Scissors size={13} />{t("studio.report.exportAllClips")}</button>}>
      {highlights.length ? <div className="sw-highlight-grid">{highlights.map((item, index) => <article className="sw-highlight-card" key={index}>
        <span className="sw-mono sw-amber-text">{clock(item.startSec)}–{clock(item.endSec)}</span><h4>{item.title}</h4><p className="sw-muted">{item.reason}</p>
        <div className="sw-actions"><button type="button" className="sw-button sw-small" onClick={() => seek(item.startSec)}><Play size={13} />{t("studio.player.jump")}</button>
          <button type="button" className="sw-button sw-amber sw-small" disabled={Boolean(busy)} onClick={() => void exportClip(item.startSec, item.endSec, item.title)}><Scissors size={13} />{t("studio.player.clip")}</button></div>
      </article>)}</div> : <p className="sw-muted">{t(video.overview ? "studio.report.noHighlights" : "studio.noOverviewHint")}</p>}
    </StudioCard>

    {(video.exportedClips?.length ?? 0) > 0 && <StudioCard title={t("studio.report.exports")}><div className="sw-exported-clips">{video.exportedClips?.map((clip, index) => <div className="sw-exported-clip" key={clip.id || index}>
      <div><strong>{clip.label}</strong><span className="sw-mono sw-muted">{clock(clip.startSec)}–{clock(clip.endSec)}</span></div>
      <button type="button" className="sw-button sw-small" disabled={Boolean(busy) || !clip.path} onClick={() => void openFile(clip.path)}><Play size={13} />{t("studio.report.openClip")}</button>
    </div>)}</div></StudioCard>}

    <div className="sw-actions sw-report-exports">
      <button type="button" className="sw-button" disabled={Boolean(busy) || !video.overview} onClick={() => void copyMarkdown()}><Copy size={14} />{t("studio.copyMarkdown")}</button>
      <button type="button" className="sw-button sw-primary" disabled={Boolean(busy) || !video.overview} onClick={() => void exportReport("md")}><Download size={14} />{t("studio.exportMarkdown")}</button>
      <button type="button" className="sw-button" disabled={Boolean(busy)} onClick={() => void exportReport("json")}><Download size={14} />{t("studio.exportJson")}</button>
    </div>
  </div>;
}
