import { useEffect, useMemo, useState } from "react";
import { ArrowRight, Film, Focus, ScanLine, Sparkles, Square, WandSparkles } from "lucide-react";
import { api } from "../../api";
import { useI18n } from "../../i18n";
import { collectVideoTags, fmtClock, videoTitle, type PipelineProgressEvent, type QueueTask, type VideoRecord } from "../../types";

export function processingPhase(stage: string): number {
  if (/enrich|merge|complete/.test(stage)) return 4;
  if (/detail|segment/.test(stage)) return 3;
  if (/overview|sheet|compose/.test(stage)) return 2;
  return 1;
}
export function ProcessingAnimStage({ task, video, events, demoToken = 0 }: { task?: QueueTask; video?: VideoRecord; events: PipelineProgressEvent[]; demoToken?: number }) {
  const { t } = useI18n();
  const [demo, setDemo] = useState(false);
  const [tick, setTick] = useState(0);
  useEffect(() => { if (demoToken > 0) { setDemo(true); setTick(0); } }, [demoToken]);
  useEffect(() => {
    if (!demo) return;
    const started = performance.now();
    const timer = window.setInterval(() => setTick(Math.min(87, Math.floor((performance.now() - started) / 95))), 95);
    return () => clearInterval(timer);
  }, [demo, demoToken]);
  const latest = events.at(-1);
  const phase = demo ? Math.min(4, Math.floor(tick / 20) + 1) : task ? processingPhase(latest?.stage || task.currentStage) : 0;
  const paths = useMemo(() => {
    const unique = new Set<string>();
    (video?.extraction?.frames ?? []).forEach(frame => unique.add(frame.path));
    events.forEach(event => { if (event.previewFramePath) unique.add(event.previewFramePath); });
    return Array.from(unique).slice(-12);
  }, [video, events]);
  const segment = [...events].reverse().find(event => event.activeSegment)?.activeSegment;
  const activeSegment = segment || video?.overview?.detailSegments.find(item => item.enabled);
  const stream = useMemo(() => events.filter(event => processingPhase(event.stage) === 4).map(event => event.streamChunk ?? "").join(""), [events]);
  const partialSummary = stream.match(/"enriched_summary"\s*:\s*"((?:\\.|[^"\\])*)/)?.[1]?.replace(/\\n/g, "\n").replace(/\\"/g, '"');
  const summary = demo ? t("anim.demoSummary").slice(0, Math.max(0, tick - 60) * 5) : video?.enriched?.enrichedSummary || partialSummary || stream;
  const tags = demo ? (tick > 77 ? [t("anim.demoTag1"), t("anim.demoTag2")] : []) : video ? collectVideoTags(video).slice(0, 3) : [];
  const sheetPath = video?.extraction?.contactSheets[0];
  const detailPath = video?.detailResults.at(-1)?.contactSheets[0] || paths.at(-1);
  const phases = ["scan", "sheet", "focus", "merge"];
  return <section className={`anim-stage ${demo ? "is-demo" : ""}`} aria-label={t("anim.title")}><div className="anim-heading"><div><div className="anim-heading-title">{task || demo ? <span className="pulse-dot"/> : <Film size={17}/>}<h2>{demo ? t("anim.demoVideo") : video ? videoTitle(video) : t("anim.idle")}</h2>{phase > 0 && <span className="badge badge-active">{t("anim.phase", { stage: phase })}</span>}</div><p>{demo ? t("anim.demoLabel") : latest?.message || t("anim.waiting")}</p></div><button className={`btn btn-sm ${demo ? "btn-amber" : "btn-violet"}`} onClick={() => { setDemo(value => !value); setTick(0); }}>{demo ? <Square size={12}/> : <Sparkles size={13}/>} {t(demo ? "anim.stopDemo" : "anim.demo")}</button></div>
    <div className="anim-pipeline-flow">
      {phases.map((key, index) => <div className="anim-flow-group" key={key}>
        {index > 0 && <span className={`flow-arrow ${phase > index ? "active" : ""}`}><ArrowRight size={18}/></span>}
        <div className={`anim-box ${phase >= index + 1 ? index === 2 ? "lit-v" : index === 3 ? "lit-g" : "lit" : ""}`}>
          {index === 0 && phase === 1 && <div className="scan-beam"/>}
          <div className="anim-box-title"><strong>{index + 1}. {t(`anim.${key}`)}</strong>{index === 0 && <span className="mono">{t("anim.frames", { count: demo ? Math.min(12, tick) : paths.length })}</span>}</div>
          {index === 0 && <div className="film-strip">{Array.from({ length: 8 }, (_, item) => <div className={`film-cell ${demo ? tick >= item + 1 ? "pop demo-frame" : "" : paths[item] ? "pop" : ""}`} key={paths[item] ?? item} style={demo ? { "--demo-hue": `${item * 38 + 175}deg` } as React.CSSProperties : undefined}>{!demo && paths[item] && <img src={api.assetUrl(paths[item])} alt=""/>}{demo && tick >= item + 1 && <Film size={13}/>}</div>)}</div>}
          {index === 1 && (sheetPath && !demo ? <img className="anim-sheet-image" src={api.assetUrl(sheetPath)} alt={t("anim.sheet")}/> : <div className="sheet-mini">{Array.from({ length: 25 }, (_, item) => <div className={`sheet-mini-cell ${demo && tick > 20 + item / 2 ? "demo-frame pop" : ""}`} key={item} style={demo ? { "--demo-hue": `${item * 23 + 175}deg` } as React.CSSProperties : undefined}>{!demo && paths[item % Math.max(1, paths.length)] && <img src={api.assetUrl(paths[item % paths.length])} alt=""/>}</div>)}</div>)}
          {index === 2 && <div className="anim-focus"><div className="focus-background">{detailPath && !demo ? <img src={api.assetUrl(detailPath)} alt=""/> : <Focus size={42} strokeWidth={1}/>}<div className={`focus-target ${phase === 3 ? "focus-reticle" : ""}`}><span>{demo ? "02:18 – 02:34" : activeSegment ? `${fmtClock(activeSegment.startSec)} – ${fmtClock(activeSegment.endSec)}` : t("anim.waitSegment")}</span></div></div><span className="focus-label truncate">{demo ? t("anim.demoTag1") : activeSegment?.label ?? ""}</span></div>}
          {index === 3 && <div className="anim-output"><WandSparkles size={18}/><p>{summary || t("anim.waitMerge")}</p><div className="tag-row">{tags.map(tag => <span className="tag-pill pop" key={tag}>+ #{tag}</span>)}</div></div>}
          <small>{t(`anim.${key}Hint`)}</small>
        </div>
      </div>)}
    </div>
    <div className="anim-bottom-line"><ScanLine size={12}/><span>{demo ? t("anim.demoLabel") : t("queue.live")}</span>{latest && !demo && <time className="mono">{new Date(latest.timestamp).toLocaleTimeString()}</time>}</div>
  </section>;
}
