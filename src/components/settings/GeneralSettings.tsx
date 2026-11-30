import { Monitor, Moon, Sun } from "lucide-react";
import { useI18n } from "../../i18n";
import type { AppearanceSettings, Language, ThemeMode } from "../../types";
import { VersionBadge } from "../common/VersionBadge";
import { BrandLogo } from "../common/BrandLogo";
import { Field, Section } from "../common/UI";

export function GeneralSettings({ value, onChange }: { value: AppearanceSettings; onChange: (value: Partial<AppearanceSettings>) => void }) {
  const { t } = useI18n();
  return <><Section title={t("settings.appearance")} description={t("settings.generalHint")}><Field label={t("settings.theme")}><div className="theme-cards">{([{ mode: "dark", icon: Moon }, { mode: "light", icon: Sun }, { mode: "system", icon: Monitor }] as const).map(({ mode, icon: Icon }) => <button key={mode} className={`theme-card ${value.theme === mode ? "active" : ""}`} onClick={event => { event.preventDefault(); onChange({ theme: mode as ThemeMode }); }}><div className={`theme-preview ${mode}`}><span/><span/><span/></div><Icon size={18}/><strong>{t(`theme.${mode}`)}</strong><small>{t(`theme.${mode}Hint`)}</small></button>)}</div></Field>
    <div className="form-2"><Field label={t("settings.language")}><select value={value.language} onChange={event => onChange({ language: event.target.value as Language })}><option value="zh-CN">{t("settings.chinese")}</option><option value="en-US">{t("settings.english")}</option></select></Field><Field label={t("settings.density")}><select value={value.density} onChange={event => onChange({ density: event.target.value as AppearanceSettings["density"] })}><option value="comfortable">{t("settings.comfortable")}</option><option value="compact">{t("settings.compact")}</option></select></Field><Field label={t("settings.close")}><select value={value.closeBehavior} onChange={event => onChange({ closeBehavior: event.target.value as AppearanceSettings["closeBehavior"] })}><option value="tray">{t("settings.tray")}</option><option value="exit">{t("settings.exit")}</option></select></Field><Field label={t("settings.motion")}><select value={value.reduceMotion ? "reduced" : "full"} onChange={event => onChange({ reduceMotion: event.target.value === "reduced" })}><option value="full">{t("settings.fullMotion")}</option><option value="reduced">{t("settings.reducedMotion")}</option></select></Field></div></Section>
    <Section title={t("settings.about")}><div className="about-brand"><BrandLogo size={58}/><div><h2>{t("app.name")} <VersionBadge/></h2><p>{t("settings.aboutHint")}</p><small>{t("common.localFirst")}</small></div></div></Section></>;
}
