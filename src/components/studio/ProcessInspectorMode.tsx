import { RefreshCw } from "lucide-react";
import { useMemo, useState } from "react";
import { useI18n } from "../../i18n";
import { useStudio } from "./context";
import { DetailSegmentEditor } from "./DetailSegmentEditor";
import { diffPhrases } from "./diff";
import { studioMessages } from "./messages";
import type { TaskKind } from "./model";
import { AssetImage, EmptyStudio, PromptAndResponse, RawText, SheetImages, StudioCard } from "./shared";
import { clock, frameRejectionKey, numberText } from "./utils";

export function ProcessInspectorMode() {
  const { t } = useI18n(studioMessages);
  const { video, busy, enqueue, showImages, seek } = useStudio();
  const [step, setStep] = useState(1);
  const extraction = video.extraction;
  const overview = video.overview;
  const details = video.detailResults;
  const enriched = video.enriched;
  const diff = useMemo(() => diffPhrases(overview?.overallSummary ?? "", enriched?.enrichedSummary ?? ""), [overview?.overallSummary, enriched?.enrichedSummary]);
  const rejectionStats = useMemo(() => {
    const counts = new Map<string, number>();
    for (const frame of extraction?.rejectedFrames ?? []) {
      const key = frameRejectionKey(frame);
      counts.set(key, (counts.get(key) ?? 0) + 1);
    }
    return Array.from(counts.entries());
  }, [extraction]);
  const extractionImages = (extraction?.contactSheets ?? []).map((path, index) => ({ path, caption: `${t("studio.inspector.sheets")} · ${index + 1}` }));
  const detailFrames = details.reduce((total, item) => total + item.frames.length, 0);
  const maxBinScore = Math.max(0.001, ...(extraction?.bins.map((bin) => bin.score) ?? []));
  const detailElapsed = details.reduce((total, item) => total + item.elapsedMs, 0);
  const detailTokens = details.reduce((total, item) => total + item.usage.totalTokens, 0);
  const detailModels = Array.from(new Set(details.map((item) => item.modelUsed))).join(" · ");
  const stages = [
    { key: "extract", ready: Boolean(extraction), elapsed: extraction?.elapsedMs, model: "", tokens: undefined, meta: extraction ? `${t("studio.count.frames", { count: extraction.frames.length })} · ${t("studio.count.sheets", { count: extraction.contactSheets.length })}` : "" },
    { key: "overview", ready: Boolean(overview), elapsed: overview?.elapsedMs, model: overview?.modelUsed, tokens: overview?.usage.totalTokens, meta: "" },
    { key: "segments", ready: Boolean(overview), elapsed: undefined, model: "", tokens: undefined, meta: overview ? t("studio.inspector.selected", { enabled: overview.detailSegments.filter((item) => item.enabled).length, total: overview.detailSegments.length }) : "" },
    { key: "detail", ready: details.length > 0, elapsed: details.length ? detailElapsed : undefined, model: detailModels, tokens: details.length ? detailTokens : undefined, meta: details.length ? t("studio.count.frames", { count: detailFrames }) : "" },
    { key: "merge", ready: Boolean(enriched), elapsed: enriched?.elapsedMs, model: enriched?.modelUsed, tokens: enriched?.usage.totalTokens, meta: "" },
  ];
  const rerun = (kind: TaskKind, disabled = false) => <button type="button" className="sw-button sw-primary sw-small" disabled={Boolean(busy) || disabled} onClick={() => void enqueue(kind)}><RefreshCw size={13} />{t(`studio.queue.${kind}`)}</button>;

  return <div className="sw-inspector">
    <div className="sw-pipe-stepper" role="tablist" aria-label={t("studio.mode.process")}>
      {stages.map((item, index) => <button type="button" key={item.key} id={`sw-step-tab-${index + 1}`} role="tab" aria-selected={step === index + 1} aria-controls={`sw-step-${index + 1}`} className={`sw-pipe-node ${step === index + 1 ? "active" : ""}`} onClick={() => setStep(index + 1)}>
        <span className="sw-step-meta">{t("studio.inspector.step", { step: index + 1 })}{item.elapsed !== undefined && ` · ${t("studio.elapsed", { seconds: numberText(item.elapsed / 1000) })}`}</span>
        <strong>{t(`studio.inspector.${item.key}`)}</strong>
        <span className={`sw-step-state ${item.ready ? "sw-green-text" : "sw-muted"}`}>{t(item.ready ? index === 2 ? "studio.inspector.manual" : "studio.inspector.ready" : "studio.inspector.pending")}</span>
        {item.model && <span className="sw-step-meta" title={item.model}>{item.model}</span>}
        {item.tokens !== undefined && <span className="sw-step-meta">{t("studio.tokens", { count: item.tokens.toLocaleString() })}</span>}
        {item.meta && <span className="sw-step-meta">{item.meta}</span>}
      </button>)}
    </div>

    <div id={`sw-step-${step}`} role="tabpanel" aria-labelledby={`sw-step-tab-${step}`}>
      {step === 1 && <>
        <StudioCard title={t("studio.inspector.parameters")} actions={rerun("extract")}>
          {extraction ? <>
            <div className="sw-metadata-path" title={video.filePath}>{t("studio.inspector.input")}: <span className="sw-mono">{video.filePath}</span></div>
            <dl className="sw-stats">
              {([
                ["extractionMode", extraction.mode], ["budget", extraction.budget], ["candidates", extraction.candidates],
                ["selectedFrames", extraction.frames.length], ["sampleFps", extraction.sampleFps], ["binSec", extraction.binSec],
                ["sheetQuality", extraction.sheetQuality], ["duration", t("studio.elapsed", { seconds: numberText(extraction.elapsedMs / 1000) })],
              ] as const).map(([key, value]) => <div key={key}><dt>{t(`studio.inspector.${key}`)}</dt><dd>{value}</dd></div>)}
            </dl>
            {extraction.pickerConfig !== undefined && <RawText value={JSON.stringify(extraction.pickerConfig, null, 2)} json />}
            <h4>{t("studio.inspector.bins")}</h4>
            <div className="sw-bin-chart">{extraction.bins.map((bin) => {
              return <button type="button" key={bin.idx} className={`sw-bin-column ${bin.kind === "hot" ? "hot" : bin.kind === "cold" ? "cold" : "normal"}`} title={t("studio.player.heatBin", { start: clock(bin.t0), end: clock(bin.t1), kind: t(bin.kind === "hot" ? "studio.gallery.hot" : bin.kind === "cold" ? "studio.gallery.cold" : "studio.gallery.normal"), score: numberText(bin.score, 4) })} onClick={() => seek(bin.t0)}><span style={{ height: `${Math.max(3, bin.score / maxBinScore * 100)}%` }} /></button>;
            })}</div>
            <div className="sw-toolbar sw-muted sw-mono"><span>{clock(0)}</span><span>{clock(video.meta?.duration ?? 0)}</span></div>
          </> : <EmptyStudio title={t("studio.noExtraction")} hint={t("studio.noExtractionHint")} />}
        </StudioCard>
        {extraction && <>
          <StudioCard title={t("studio.inspector.sheets")} subtitle={t("studio.count.sheets", { count: extractionImages.length })}>
            {extractionImages.length ? <SheetImages images={extractionImages} /> : <p className="sw-muted">{t("studio.notRecorded")}</p>}
          </StudioCard>
          <StudioCard title={t("studio.inspector.rejected")} subtitle={t("studio.inspector.rejectedHint")}>
            <div className="sw-tags">{rejectionStats.map(([key, count]) => <span className="sw-badge sw-danger" key={key}>{t(key)} · {count}</span>)}</div>
            {(extraction.rejectedFrames?.length ?? 0) > 0 ? <div className="sw-frame-grid sw-rejected-grid">{extraction.rejectedFrames?.map((frame, index) => <button type="button" className="sw-frame-card rejected" key={`${frame.path}-${index}`} title={frame.note} onClick={() => showImages(extraction.rejectedFrames!.map((item) => ({ path: item.path, caption: `${clock(item.timestamp)} · ${t(frameRejectionKey(item))}`, frame: item })), index)}>
              <AssetImage path={frame.path} alt={`${clock(frame.timestamp)} · ${t(frameRejectionKey(frame))}`} />
              <div className="sw-frame-meta"><span className="sw-mono">{clock(frame.timestamp)}</span><span className="sw-badge sw-danger">{t(frameRejectionKey(frame))}</span><span className="sw-muted">{t("studio.gallery.sharpness", { value: numberText(frame.quality.sharpness) })}</span></div>
            </button>)}</div> : <p className="sw-muted">{t("studio.inspector.noRejected")}</p>}
          </StudioCard>
        </>}
      </>}

      {step === 2 && <>
        <StudioCard title={t("studio.inspector.overview")} actions={rerun(extraction ? "overview" : "extract")}>
          {overview ? <PromptAndResponse result={overview} /> : <EmptyStudio title={t("studio.noOverview")} hint={t("studio.noOverviewHint")} />}
        </StudioCard>
        {extractionImages.length > 0 && <StudioCard title={t("studio.inspector.sheets")}><SheetImages images={extractionImages} /></StudioCard>}
      </>}

      {step === 3 && <StudioCard title={t("studio.inspector.segments")}><DetailSegmentEditor /></StudioCard>}

      {step === 4 && <>
        <div className="sw-toolbar"><h3>{t("studio.inspector.detail")}</h3>{rerun(overview ? "detail" : extraction ? "overview" : "full", Boolean(overview) && !overview!.detailSegments.some((segment) => segment.enabled))}</div>
        {!details.length && <EmptyStudio title={t("studio.noDetails")} hint={t("studio.noDetailsHint")} />}
        {details.map((result, index) => <details className="sw-detail-result" key={`${result.segmentId}-${index}`} open={index === 0}>
          <summary><span className="sw-mono">{clock(result.startSec)}–{clock(result.endSec)}</span><strong>{result.label}</strong><span className="sw-badge sw-violet">{t("studio.count.frames", { count: result.frames.length })}</span></summary>
          <div className="sw-detail-content">
            <p className="sw-muted">{t("studio.inspector.padded", { start: clock(result.paddedStartSec), end: clock(result.paddedEndSec) })}</p>
            {result.reason && <p className="sw-muted">{result.reason}</p>}
            <SheetImages images={result.contactSheets.map((path, sheetIndex) => ({ path, caption: `${result.label} · ${sheetIndex + 1}` }))} />
            <div className="sw-detail-frames">{result.frames.map((frame, frameIndex) => <button type="button" className="sw-image-button" key={`${frame.path}-${frameIndex}`} onClick={() => showImages(result.frames.map((item) => ({ path: item.path, caption: `${result.label} · ${clock(item.timestamp)}`, frame: item })), frameIndex)}>
              <AssetImage path={frame.path} alt={`${result.label} · ${clock(frame.timestamp)}`} /><span className="sw-mono">{clock(frame.timestamp)}</span>
            </button>)}</div>
            <StudioCard title={t("studio.inspector.keyDetails")}><div className="sw-prose">{result.detailedDescription}</div>
              {result.keyDetails.length > 0 && <ul className="sw-takeaways">{result.keyDetails.map((item, itemIndex) => <li key={itemIndex}>{item}</li>)}</ul>}
              {result.objectsAndSubjects.length > 0 && <p><strong>{t("studio.inspector.objects")}: </strong>{result.objectsAndSubjects.join(" · ")}</p>}
              {result.visibleText.length > 0 && <div className="sw-ocr-list">{result.visibleText.map((text, textIndex) => <button type="button" className="sw-citation" key={textIndex} title={t("studio.report.ocrRange")} onClick={() => seek(result.startSec)}>[{clock(result.startSec)}] {text}</button>)}</div>}
              {result.extraTags.length > 0 && <div className="sw-tags">{result.extraTags.map((tag, tagIndex) => <span className="sw-tag" key={tagIndex}>#{tag}</span>)}</div>}
            </StudioCard>
            <PromptAndResponse result={result} />
          </div>
        </details>)}
      </>}

      {step === 5 && <>
        <div className="sw-toolbar"><p className="sw-muted">{t("studio.inspector.diffHint")}</p>{rerun(overview ? "detail" : extraction ? "overview" : "full", Boolean(overview) && !overview!.detailSegments.some((segment) => segment.enabled))}</div>
        {!enriched && <EmptyStudio title={t("studio.noMerge")} hint={t("studio.noMergeHint")} />}
        <div className="sw-columns">
          <StudioCard title={t("studio.inspector.initial")}><div className="sw-prose">{overview?.overallSummary || t("studio.report.emptySummary")}</div></StudioCard>
          <StudioCard title={t("studio.inspector.enriched")} className="sw-enriched-card"><div className="sw-prose">{diff.length ? diff.map((part, index) => part.added ? <mark className="sw-diff-add diff-add" key={index}>{part.text}</mark> : <span key={index}>{part.text}</span>) : t("studio.report.emptySummary")}</div></StudioCard>
        </div>
        {enriched && <PromptAndResponse result={enriched} />}
      </>}
    </div>
  </div>;
}
