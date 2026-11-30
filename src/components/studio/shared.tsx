import { convertFileSrc } from "@tauri-apps/api/core";
import { ChevronLeft, ChevronRight, Download, ExternalLink, ImagePlus, Play, X } from "lucide-react";
import { useEffect, useRef, useState, type ReactNode } from "react";
import { useI18n } from "../../i18n";
import type { TokenUsage } from "../../types";
import { useStudio, type StudioImage } from "./context";
import { studioMessages } from "./messages";
import type { ModelTrace } from "./model";
import { clock, numberText } from "./utils";

export function StudioCard({ title, subtitle, actions, children, className = "" }: {
  title: string;
  subtitle?: string;
  actions?: ReactNode;
  children: ReactNode;
  className?: string;
}) {
  return <section className={`sw-card ${className}`}>
    <div className="sw-card-header">
      <div><h3>{title}</h3>{subtitle && <p className="sw-muted">{subtitle}</p>}</div>
      {actions && <div className="sw-actions">{actions}</div>}
    </div>
    {children}
  </section>;
}

export function EmptyStudio({ title, hint, action, label, disabled }: {
  title: string; hint?: string; action?: () => void; label?: string; disabled?: boolean;
}) {
  return <div className="sw-empty">
    <h3>{title}</h3>
    {hint && <p>{hint}</p>}
    {action && label && <button type="button" className="sw-button sw-primary" disabled={disabled} onClick={action}>{label}</button>}
  </div>;
}

export function AssetImage({ path, alt, className = "", eager = false }: {
  path: string; alt: string; className?: string; eager?: boolean;
}) {
  const { t } = useI18n(studioMessages);
  const [failed, setFailed] = useState(false);
  useEffect(() => setFailed(false), [path]);
  return <div className={`sw-image ${className}`}>
    {failed || !path
      ? <span className="sw-image-error" role="status">{t("studio.gallery.imageError")}</span>
      : <img src={convertFileSrc(path)} alt={alt} loading={eager ? "eager" : "lazy"} decoding="async" onError={() => setFailed(true)} />}
  </div>;
}

export function RawText({ value, emptyKey = "studio.inspector.noRaw", json = false }: {
  value?: string; emptyKey?: string; json?: boolean;
}) {
  const { t } = useI18n(studioMessages);
  let text = value || "";
  if (text && json) {
    try { text = JSON.stringify(JSON.parse(text), null, 2); } catch { /* Preserve the exact non-JSON response. */ }
  }
  return text
    ? <pre className="sw-code" tabIndex={0}>{text}</pre>
    : <p className="sw-muted sw-missing">{t(emptyKey)}</p>;
}

export function UsageStats({ result }: { result: ModelTrace & { modelUsed: string; elapsedMs: number; usage: TokenUsage } }) {
  const { t } = useI18n(studioMessages);
  return <dl className="sw-stats">
    <div><dt>{t("studio.inspector.model")}</dt><dd>{result.modelUsed || "—"}</dd></div>
    <div><dt>{t("studio.inspector.promptTokens")}</dt><dd>{result.usage.promptTokens.toLocaleString()}</dd></div>
    <div><dt>{t("studio.inspector.completionTokens")}</dt><dd>{result.usage.completionTokens.toLocaleString()}</dd></div>
    <div><dt>{t("studio.inspector.totalTokens")}</dt><dd>{result.usage.totalTokens.toLocaleString()}</dd></div>
    <div><dt>{t("studio.inspector.duration")}</dt><dd>{t("studio.elapsed", { seconds: numberText(result.elapsedMs / 1000) })}</dd></div>
    <div><dt>{t("studio.inspector.cost")}</dt><dd>{result.estimatedCostRmb === undefined ? "—" : t("studio.cost", { cost: numberText(result.estimatedCostRmb, 4) })}</dd></div>
  </dl>;
}

export function PromptAndResponse({ result }: {
  result: ModelTrace & { rawResponse: string; modelUsed: string; elapsedMs: number; usage: TokenUsage };
}) {
  const { t } = useI18n(studioMessages);
  return <>
    <UsageStats result={result} />
    <StudioCard title={t("studio.inspector.systemPrompt")}><RawText value={result.renderedSystemPrompt} emptyKey="studio.inspector.noPrompt" /></StudioCard>
    <div className="sw-columns">
      <StudioCard title={t("studio.inspector.prompt")}><RawText value={result.renderedPrompt} emptyKey="studio.inspector.noPrompt" /></StudioCard>
      <StudioCard title={t("studio.inspector.rawJson")}><RawText value={result.rawResponse} json /></StudioCard>
    </div>
  </>;
}

export function SheetImages({ images }: { images: StudioImage[] }) {
  const { t } = useI18n(studioMessages);
  const { showImages } = useStudio();
  return <div className="sw-sheet-grid">{images.map((image, index) =>
    <button type="button" className="sw-image-button" key={`${image.path}-${index}`} onClick={() => showImages(images, index)} aria-label={`${t("studio.gallery.zoom")} · ${image.caption}`}>
      <AssetImage path={image.path} alt={image.caption} />
      <span className="sw-muted sw-image-caption">{image.caption}</span>
    </button>,
  )}</div>;
}

export function StudioLightbox({ images, initialIndex, onClose }: {
  images: StudioImage[]; initialIndex: number; onClose: () => void;
}) {
  const { t } = useI18n(studioMessages);
  const { busy, seek, openFile, saveImage, setCover } = useStudio();
  const ref = useRef<HTMLDialogElement>(null);
  const [index, setIndex] = useState(Math.min(initialIndex, images.length - 1));
  const current = images[index];
  useEffect(() => {
    const dialog = ref.current;
    dialog?.showModal();
    return () => dialog?.close();
  }, []);
  if (!current) return null;
  return <dialog ref={ref} className="sw-dialog sw-lightbox" aria-label={t("studio.gallery.zoom")} onCancel={(event) => { event.preventDefault(); onClose(); }} onClick={(event) => {
    if (event.target === event.currentTarget) onClose();
  }} onKeyDown={(event) => {
    if (event.key === "ArrowLeft" || event.key === "ArrowRight") {
      event.preventDefault(); event.stopPropagation();
      setIndex((value) => (value + (event.key === "ArrowLeft" ? -1 : 1) + images.length) % images.length);
    }
  }}>
    <div className="sw-dialog-inner">
      <div className="sw-card-header"><h3>{current.caption}</h3><button type="button" className="sw-icon-button" aria-label={t("studio.close")} onClick={onClose}><X size={18} /></button></div>
      <AssetImage key={current.path} path={current.path} alt={current.caption} className="sw-lightbox-image" eager />
      <div className="sw-lightbox-footer">
        <div className="sw-actions">
          {images.length > 1 && <>
            <button type="button" className="sw-button" aria-label={t("studio.gallery.previous")} onClick={() => setIndex((value) => (value - 1 + images.length) % images.length)}><ChevronLeft size={16} /></button>
            <span className="sw-muted">{t("studio.gallery.position", { current: index + 1, total: images.length })}</span>
            <button type="button" className="sw-button" aria-label={t("studio.gallery.next")} onClick={() => setIndex((value) => (value + 1) % images.length)}><ChevronRight size={16} /></button>
          </>}
        </div>
        <div className="sw-actions">
          {current.frame && <>
            <button type="button" className="sw-button sw-amber" onClick={() => { onClose(); seek(current.frame!.timestamp); }}><Play size={14} />{clock(current.frame.timestamp)}</button>
            <button type="button" className="sw-button" disabled={Boolean(busy)} onClick={() => void setCover(current.path)}><ImagePlus size={14} />{t("studio.gallery.cover")}</button>
          </>}
          <button type="button" className="sw-button" disabled={Boolean(busy)} onClick={() => void saveImage(current.path)}><Download size={14} />{t("studio.gallery.save")}</button>
          <button type="button" className="sw-button" disabled={Boolean(busy)} onClick={() => void openFile(current.path)}><ExternalLink size={14} />{t("studio.openFile")}</button>
        </div>
      </div>
    </div>
  </dialog>;
}
