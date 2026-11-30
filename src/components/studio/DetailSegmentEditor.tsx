import { invoke } from "@tauri-apps/api/core";
import { Play, Plus, Save, Trash2 } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { useI18n } from "../../i18n";
import type { DetailSegment, VideoRecord } from "../../types";
import { useStudio } from "./context";
import { studioMessages } from "./messages";
import { EmptyStudio } from "./shared";
import { clock, validSegments } from "./utils";

type SegmentRow = { key: string; segment: DetailSegment };
const rowsFor = (segments: DetailSegment[]): SegmentRow[] => segments.map((segment) => ({ key: crypto.randomUUID(), segment: { ...segment } }));

export function DetailSegmentEditor() {
  const { t } = useI18n(studioMessages);
  const { video, currentTime, busy, perform, replaceVideo, refresh, enqueue, seek, notify } = useStudio();
  const segments = video.overview?.detailSegments ?? [];
  const fingerprint = JSON.stringify(segments);
  const lastSynced = useRef(fingerprint);
  const [rows, setRows] = useState<SegmentRow[]>(() => rowsFor(segments));
  const [dirty, setDirty] = useState(false);
  const [error, setError] = useState("");
  const duration = video.meta?.duration ?? 0;

  useEffect(() => {
    if (!dirty && fingerprint !== lastSynced.current) {
      setRows(rowsFor(JSON.parse(fingerprint) as DetailSegment[]));
      lastSynced.current = fingerprint;
    }
  }, [dirty, fingerprint]);

  const update = (key: string, patch: Partial<DetailSegment>) => {
    setRows((previous) => previous.map((row) => row.key === key ? { ...row, segment: { ...row.segment, ...patch } } : row));
    setDirty(true); setError("");
  };
  const add = () => {
    const start = duration > 0 ? Math.min(currentTime, Math.max(0, duration - 1)) : Math.max(0, currentTime);
    setRows((previous) => [...previous, { key: crypto.randomUUID(), segment: {
      id: crypto.randomUUID(), label: t("studio.inspector.newSegment", { number: previous.length + 1 }),
      startSec: Math.round(start * 10) / 10, endSec: Math.round((duration > 0 ? Math.min(duration, start + 8) : start + 8) * 10) / 10,
      reason: t("studio.inspector.newReason"), priority: "high", enabled: true,
    } }]);
    setDirty(true); setError("");
  };

  const save = async (runSelected: boolean) => {
    const edited = rows.map(({ segment }) => ({ ...segment, id: segment.id.trim(), label: segment.label.trim(), reason: segment.reason.trim() }));
    if (!validSegments(edited, duration)) { setError(t("studio.inspector.segmentsInvalid")); return; }
    if (runSelected && !edited.some((segment) => segment.enabled)) { setError(t("studio.inspector.selectOne")); return; }
    const result = await perform(runSelected ? "run-selected-details" : "save-segments", async () => {
      const next = await invoke<VideoRecord>("update_detail_segments", { videoId: video.id, segments: edited });
      replaceVideo(next);
      // Persist the complete edited list first. The queue processes enabled segments only.
      if (runSelected) await invoke("enqueue_tasks", { videoIds: [video.id], taskKind: "detail", restart: true });
      await refresh();
      return next;
    }, t(runSelected ? "studio.queued" : "studio.saved"));
    if (result.ok) {
      const saved = result.value.overview?.detailSegments ?? edited;
      lastSynced.current = JSON.stringify(saved);
      setRows(rowsFor(saved)); setDirty(false); setError("");
    }
  };

  if (!video.overview) return <EmptyStudio title={t("studio.noOverview")} hint={t("studio.noOverviewHint")} label={t(video.extraction ? "studio.queue.overview" : "studio.queue.full")} action={() => void enqueue(video.extraction ? "overview" : "full")} disabled={Boolean(busy)} />;

  return <div className="sw-segment-editor">
    <div className="sw-toolbar"><div className="sw-actions"><span className="sw-badge sw-violet">{t("studio.inspector.selected", { enabled: rows.filter((row) => row.segment.enabled).length, total: rows.length })}</span>{dirty && <span className="sw-amber-text">{t("studio.inspector.unsaved")}</span>}</div>
      <button type="button" className="sw-button sw-soft" disabled={Boolean(busy)} onClick={add}><Plus size={14} />{t("studio.inspector.addSegment")}</button>
    </div>
    {!rows.length && <EmptyStudio title={t("studio.noSegments")} hint={t("studio.noSegmentsHint")} label={t("studio.inspector.addSegment")} action={add} disabled={Boolean(busy)} />}
    {rows.map(({ key, segment }) => <fieldset className={`sw-segment-row ${segment.enabled ? "enabled" : ""}`} key={key} disabled={Boolean(busy)}>
      <legend><span className="sw-mono">{clock(segment.startSec)}–{clock(segment.endSec)}</span></legend>
      <div className="sw-toolbar"><label className="sw-checkbox"><input type="checkbox" checked={segment.enabled} onChange={(event) => update(key, { enabled: event.target.checked })} />{t("studio.inspector.enabled")}</label>
        <div className="sw-actions"><button type="button" className="sw-button sw-small" onClick={() => seek(segment.startSec)} disabled={!Number.isFinite(segment.startSec)}><Play size={12} />{t("studio.player.jump")}</button><button type="button" className="sw-button sw-danger sw-small" onClick={() => { setRows((previous) => previous.filter((row) => row.key !== key)); setDirty(true); }}><Trash2 size={12} />{t("studio.delete")}</button></div>
      </div>
      <div className="sw-segment-fields">
        <label className="sw-field sw-segment-name"><span>{t("studio.inspector.segmentLabel")}</span><input value={segment.label} onChange={(event) => update(key, { label: event.target.value })} required /></label>
        <label className="sw-field"><span>{t("studio.inspector.start")}</span><input type="number" min="0" max={duration || undefined} step="0.1" value={Number.isFinite(segment.startSec) ? segment.startSec : ""} onChange={(event) => update(key, { startSec: event.target.valueAsNumber })} required /></label>
        <label className="sw-field"><span>{t("studio.inspector.end")}</span><input type="number" min="0" max={duration || undefined} step="0.1" value={Number.isFinite(segment.endSec) ? segment.endSec : ""} onChange={(event) => update(key, { endSec: event.target.valueAsNumber })} required /></label>
        <label className="sw-field"><span>{t("studio.inspector.priority")}</span><select value={segment.priority} onChange={(event) => update(key, { priority: event.target.value })}>{["high", "medium", "low"].map((priority) => <option value={priority} key={priority}>{t(`studio.inspector.priority.${priority}`)}</option>)}</select></label>
      </div>
      <label className="sw-field"><span>{t("studio.inspector.reason")}</span><textarea rows={2} value={segment.reason} onChange={(event) => update(key, { reason: event.target.value })} required /></label>
      <label className="sw-field"><span>{t("studio.inspector.segmentId")}</span><input className="sw-mono" value={segment.id} onChange={(event) => update(key, { id: event.target.value })} required /></label>
    </fieldset>)}
    {error && <p className="sw-error" role="alert">{error}</p>}
    <div className="sw-actions sw-sticky-actions">
      <button type="button" className="sw-button" disabled={Boolean(busy) || !dirty} onClick={() => { setRows(rowsFor(segments)); lastSynced.current = fingerprint; setDirty(false); setError(""); }}>{t("studio.cancel")}</button>
      <button type="button" className="sw-button" disabled={Boolean(busy) || !dirty} onClick={() => void save(false)}><Save size={14} />{t("studio.inspector.saveSegments")}</button>
      <button type="button" className="sw-button sw-primary" disabled={Boolean(busy) || !rows.some((row) => row.segment.enabled)} onClick={() => {
        if (!rows.some((row) => row.segment.enabled)) { notify(t("studio.inspector.selectOne")); return; }
        void save(true);
      }}>{t("studio.inspector.runSelected")}</button>
    </div>
  </div>;
}
