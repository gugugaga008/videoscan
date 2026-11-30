import { Download, ExternalLink, ImageOff } from "lucide-react";
import { api } from "../../api";
import { useI18n } from "../../i18n";
import { Modal } from "./Modal";
import { SafeImage } from "./SafeImage";

export function Lightbox({ src, title, onClose }: { src: string; title?: string; onClose: () => void }) {
  const { t } = useI18n();
  const url = /^(https?:|blob:|data:|asset:)/.test(src) ? src : api.assetUrl(src);
  return <Modal wide title={title || t("nav.library")} onClose={onClose} className="lightbox-modal" footer={<><a className="btn btn-sm" href={url} target="_blank" rel="noreferrer"><ExternalLink size={14}/>{t("common.expand")}</a><a className="btn btn-primary btn-sm" href={url} download><Download size={14}/>{t("common.export")}</a></>}><SafeImage className="lightbox-image" src={url} alt={title || ""} fallback={<div className="image-unavailable"><ImageOff size={32}/><p>{t("image.unavailable")}</p></div>}/></Modal>;
}
