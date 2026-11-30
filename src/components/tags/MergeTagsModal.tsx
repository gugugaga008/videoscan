import { useState } from "react";
import { Merge } from "lucide-react";
import { api } from "../../api";
import { useI18n } from "../../i18n";
import type { TagStat } from "../../types";
import { Modal } from "../common/Modal";
import { ErrorNotice, Field, Spinner, errorText } from "../common/UI";

export function MergeTagsModal({ tags, initial, onClose, onMerged }: { tags: TagStat[]; initial: string[]; onClose: () => void; onMerged: (count: number) => Promise<void> }) {
  const { t } = useI18n();
  const [selected, setSelected] = useState(new Set(initial));
  const [target, setTarget] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const merge = async () => {
    if (selected.size < 2 || !target.trim()) { setError(t("tags.invalidMerge")); return; }
    setBusy(true); setError(null);
    try { const count = await api.mergeTags(Array.from(selected), target.trim()); await onMerged(count); onClose(); }
    catch (e) { setError(errorText(e)); } finally { setBusy(false); }
  };
  return <Modal title={t("tags.mergeTitle")} onClose={onClose} busy={busy} footer={<><button className="btn" onClick={onClose} disabled={busy}>{t("common.cancel")}</button><button className="btn btn-primary" onClick={() => void merge()} disabled={busy || selected.size < 2 || !target.trim()}>{busy ? <Spinner/> : <Merge size={15}/>} {t("tags.merge")}</button></>}><p className="text-muted">{t("tags.mergeHint")}</p><ErrorNotice error={error}/><div className="field"><span className="field-label">{t("tags.source")}</span><div className="tag-row merge-tag-cloud">{tags.map(({ tag, count }) => <button key={tag} className={`tag-pill ${selected.has(tag) ? "selected" : ""}`} onClick={() => setSelected(previous => { const next = new Set(previous); if (next.has(tag)) next.delete(tag); else next.add(tag); return next; })}>#{tag}<span className="mono">{count}</span></button>)}</div></div><Field label={t("tags.target")}><input placeholder={t("tags.targetPlaceholder")} value={target} onChange={event => setTarget(event.target.value)} onKeyDown={event => { if (event.key === "Enter") void merge(); }}/></Field></Modal>;
}
