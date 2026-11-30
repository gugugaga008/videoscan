import { useEffect, useMemo, useRef, useState } from "react";
import { ArrowRight, Clock3, Search, Sparkles, Type, X, Film } from "lucide-react";
import { api } from "../../api";
import { useI18n } from "../../i18n";
import { collectVideoTags, fmtClock, videoTitle, type GlobalSearchResult, type SearchScope, type VideoRecord } from "../../types";
import { SafeImage } from "../common/SafeImage";
import { EmptyState, ErrorNotice, Spinner, errorText } from "../common/UI";

const emptyResults: GlobalSearchResult = { videos: [], ocrHits: [], momentHits: [] };
function readRecent(): string[] { try { const value: unknown = JSON.parse(localStorage.getItem("videoscan.recentSearches") || "[]"); return Array.isArray(value) ? value.filter((item): item is string => typeof item === "string").slice(0, 12) : []; } catch { return []; } }
function Highlight({ text, query }: { text: string; query: string }) {
  if (!query) return <>{text}</>;
  const start = text.toLocaleLowerCase().indexOf(query.toLocaleLowerCase());
  return start < 0 ? <>{text}</> : <>{text.slice(0, start)}<mark>{text.slice(start, start + query.length)}</mark>{text.slice(start + query.length)}</>;
}
export function GlobalSearchView({ focusToken, videos, onOpen, onError }: { focusToken: number; videos: VideoRecord[]; onOpen: (videoId: string, initialSeek?: number) => void; onError: (error: unknown) => void }) {
  const { t } = useI18n();
  const [query, setQuery] = useState("");
  const [scope, setScope] = useState<SearchScope>("all");
  const [result, setResult] = useState(emptyResults);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [recent, setRecent] = useState(readRecent);
  const input = useRef<HTMLInputElement>(null);
  useEffect(() => { input.current?.focus(); }, [focusToken]);
  const remember = (value: string) => {
    const keyword = value.trim(); if (!keyword) return;
    setRecent(previous => { const next = [keyword, ...previous.filter(item => item !== keyword)].slice(0, 12); try { localStorage.setItem("videoscan.recentSearches", JSON.stringify(next)); } catch { /* Optional local search history. */ } return next; });
  };
  useEffect(() => {
    const keyword = query.trim();
    if (!keyword) { setResult(emptyResults); setBusy(false); setError(null); return; }
    let cancelled = false;
    setBusy(true); setError(null);
    const timer = window.setTimeout(() => {
      void api.globalSearch(keyword, scope).then(data => { if (!cancelled) { setResult(data); remember(keyword); } }).catch(e => { if (!cancelled) { setError(errorText(e)); setResult(emptyResults); } }).finally(() => { if (!cancelled) setBusy(false); });
    }, 260);
    return () => { cancelled = true; clearTimeout(timer); };
  }, [query, scope]);
  const popular = useMemo(() => { const map = new Map<string, number>(); videos.forEach(video => collectVideoTags(video).forEach(tag => map.set(tag, (map.get(tag) ?? 0) + 1))); return Array.from(map).sort((a, b) => b[1] - a[1]).slice(0, 12).map(([tag]) => tag); }, [videos]);
  const count = result.videos.length + result.ocrHits.length + result.momentHits.length;
  const open = (id: string, seek?: number) => { remember(query); try { onOpen(id, seek); } catch (e) { onError(e); } };
  return <section className="main-view"><div className="scroll-pane search-page"><div className="search-hero"><div className="search-emblem"><Search size={24}/><span className="search-emblem-spark"><Sparkles size={12}/></span></div><h1>{t("search.title")}</h1><p>{t("search.subtitle")}</p>
    <div className="search-mega-box"><Search size={21}/><input ref={input} aria-label={t("nav.search")} placeholder={t("search.placeholder")} value={query} onChange={event => setQuery(event.target.value)} onKeyDown={event => { if (event.key === "Enter") remember(query); }}/>{busy ? <Spinner/> : query && <button className="icon-btn" title={t("common.clear")} onClick={() => { setQuery(""); input.current?.focus(); }}><X size={17}/></button>}<kbd className="kbd">Ctrl + K</kbd></div>
    <div className="search-scope-tabs" role="tablist">{(["all", "video", "ocr", "moment"] as const).map(key => <button key={key} role="tab" aria-selected={scope === key} className={`tag-pill ${scope === key ? "selected" : ""}`} onClick={() => setScope(key)}>{key === "video" ? <Film size={13}/> : key === "ocr" ? <Type size={13}/> : key === "moment" ? <Clock3 size={13}/> : <Sparkles size={13}/>} {t(`search.${key}`)}</button>)}</div>
  </div><div className="search-results"><ErrorNotice error={error}/>
    {!query.trim() ? <><div className="card search-discovery">{popular.length > 0 && <div><h2 className="sub-section-title">{t("search.popular")}</h2><div className="tag-row">{popular.map(tag => <button className="tag-pill" key={tag} onClick={() => setQuery(tag)}>#{tag}</button>)}</div></div>}{recent.length > 0 && <div><div className="card-hd"><h2 className="sub-section-title">{t("search.recent")}</h2><button className="text-btn" onClick={() => { setRecent([]); try { localStorage.removeItem("videoscan.recentSearches"); } catch { /* Optional cache. */ } }}>{t("search.clearHistory")}</button></div><div className="tag-row">{recent.map(keyword => <button className="tag-pill" key={keyword} onClick={() => setQuery(keyword)}><Clock3 size={11}/>{keyword}</button>)}</div></div>}</div><EmptyState compact icon={Search} title={t("search.startTitle")} description={t("search.startHint")}/></> : !busy && !error && count === 0 ? <EmptyState icon={Search} title={t("search.empty", { query })} description={t("search.emptyHint")}/> : <div className={busy ? "is-loading" : ""} aria-busy={busy}>
      {count > 0 && <div className="results-summary">{t("search.results", { count })}</div>}
      {result.ocrHits.length > 0 && <section><h2 className="search-group-title"><Type size={15}/>{t("search.ocrHits", { count: result.ocrHits.length })}</h2>{result.ocrHits.map((hit, index) => <button key={`${hit.videoId}-${hit.timestampSec}-${index}`} className="search-hit-row" onClick={() => open(hit.videoId, hit.timestampSec)}><span className="badge badge-warn mono">OCR · {fmtClock(hit.timestampSec)}</span><span className="search-hit-copy"><strong><Highlight text={hit.text} query={query.trim()}/></strong><small>{t("search.source", { name: hit.videoTitle })}</small></span><span className="search-hit-action">{t("search.seek")}<ArrowRight size={14}/></span></button>)}</section>}
      {result.momentHits.length > 0 && <section><h2 className="search-group-title"><Clock3 size={15}/>{t("search.momentHits", { count: result.momentHits.length })}</h2>{result.momentHits.map((hit, index) => <button key={`${hit.videoId}-${hit.startSec}-${index}`} className="search-hit-row" onClick={() => open(hit.videoId, hit.startSec)}><span className="search-hit-time"><span className="badge badge-active">{t(`search.${hit.kind}`)}</span><span className="mono">{fmtClock(hit.startSec)} – {fmtClock(hit.endSec)}</span></span><span className="search-hit-copy"><strong><Highlight text={hit.title} query={query.trim()}/></strong><span><Highlight text={hit.snippet} query={query.trim()}/></span><small>{t("search.source", { name: hit.videoTitle })}</small></span><span className="search-hit-action">{t("search.seek")}<ArrowRight size={14}/></span></button>)}</section>}
      {result.videos.length > 0 && <section><h2 className="search-group-title"><Film size={15}/>{t("search.videoHits", { count: result.videos.length })}</h2>{result.videos.map(video => <button key={video.id} className="search-hit-row" onClick={() => open(video.id)}><span className="search-video-preview">{video.coverPath ? <SafeImage loading="lazy" src={api.assetUrl(video.coverPath)} alt="" fallback={<Film size={22}/>}/> : <Film size={22}/>}<span className="mono">{fmtClock(video.meta?.duration ?? 0)}</span></span><span className="search-hit-copy"><strong><Highlight text={videoTitle(video)} query={query.trim()}/></strong><span><Highlight text={video.enriched?.enrichedSummary || video.overview?.overallSummary || video.filename} query={query.trim()}/></span><span className="tag-row">{collectVideoTags(video).slice(0, 5).map(tag => <span className="tag-pill" key={tag}>#{tag}</span>)}</span></span><span className="search-hit-action">{t("search.open")}<ArrowRight size={14}/></span></button>)}</section>}
    </div>}
  </div></div></section>;
}
