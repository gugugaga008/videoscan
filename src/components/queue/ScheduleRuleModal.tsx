import { useRef, useState } from "react";
import { FolderOpen, Moon, Save } from "lucide-react";
import { api } from "../../api";
import { useI18n } from "../../i18n";
import type { AppSettings, ProjectSummary, ProviderConfig, ScheduleRule, ScheduleRuleInput } from "../../types";
import { Modal } from "../common/Modal";
import { ErrorNotice, Field, Spinner, Toggle } from "../common/UI";
import { frontendErrorText } from "../common/frontendErrors";
import { RoutingSettings } from "../settings/RoutingSettings";
import { scheduleMessages } from "./scheduleMessages";

interface Props {rule:ScheduleRule|null;settings:AppSettings;projects:ProjectSummary[];providers:ProviderConfig[];onClose:()=>void;onSaved:()=>Promise<void>;onNavigate:(target:string)=>void;}
export function ScheduleRuleModal({rule,settings,projects,providers,onClose,onSaved,onNavigate}:Props){
  const {t}=useI18n(scheduleMessages);
  const [draft,setDraft]=useState<ScheduleRuleInput>(()=>rule?structuredClone(rule):{
    id:null,name:t("schedule.newName"),enabled:true,startTime:"22:00",endTime:"06:00",daysOfWeek:[1,2,3,4,5,6,7],scopeKind:"all",scopeValue:"",sortOrder:"shortest_first",includeFailed:true,
    overrideModelEnabled:false,overrideRouting:structuredClone(settings.modelRouting),overrideVlmWorkers:null,maxVideosPerRun:0,maxTokensPerRun:0,maxCostRmbPerRun:0,consecutiveFailLimit:3,
  });
  const [error,setError]=useState<string|null>(null),[busy,setBusy]=useState(false);
  const saving=useRef(false),[picking,setPicking]=useState(false);
  const patch=(value:Partial<ScheduleRuleInput>)=>setDraft(previous=>({...previous,...value}));
  const overnight=draft.startTime>draft.endTime;
  const pickFolder=async()=>{setPicking(true);try{const path=await api.pickFolder();if(path)patch({scopeValue:path});}catch(cause){setError(frontendErrorText(cause));}finally{setPicking(false);}};
  const validate=():string|null=>{
    if(!draft.name.trim())return t("schedule.validation.name");
    if(!/^([01]\d|2[0-3]):[0-5]\d$/.test(draft.startTime)||!/^([01]\d|2[0-3]):[0-5]\d$/.test(draft.endTime)||draft.startTime===draft.endTime)return t("schedule.validation.time");
    if(!draft.daysOfWeek.length)return t("schedule.validation.days");
    if((draft.scopeKind==="project"&&!projects.some(project=>project.id===draft.scopeValue))||(draft.scopeKind==="folder"&&!draft.scopeValue.trim()))return t("schedule.validation.scope");
    if(![draft.maxVideosPerRun,draft.maxTokensPerRun,draft.consecutiveFailLimit].every(value=>Number.isSafeInteger(value)&&value>=0)||!Number.isFinite(draft.maxCostRmbPerRun)||draft.maxCostRmbPerRun<0)return t("schedule.validation.budget");
    if(draft.overrideModelEnabled){
      const stages=["overview","detail",...(draft.overrideRouting.useLlmMerge?["merge"]:[])] as const;
      for(const stage of stages){const route=draft.overrideRouting[stage as "overview"|"detail"|"merge"];const provider=providers.find(item=>item.id===route.providerId&&item.enabled);if(!provider||!route.model.trim()||!provider.models.includes(route.model))return t("schedule.validation.route");}
    }
    return null;
  };
  const save=async()=>{if(saving.current)return;const invalid=validate();if(invalid){setError(invalid);return;}saving.current=true;setBusy(true);setError(null);try{const saved=await api.upsertScheduleRule({...draft,name:draft.name.trim(),scopeValue:draft.scopeKind==="all"?"":draft.scopeValue.trim(),daysOfWeek:[...draft.daysOfWeek].sort((a,b)=>a-b)});patch({id:saved.id});await onSaved();onClose();}catch(cause){setError(frontendErrorText(cause));}finally{saving.current=false;setBusy(false);}};
  return <Modal wide title={t(rule?"schedule.edit":"schedule.new")} onClose={onClose} busy={busy||picking} footer={<><button className="btn" disabled={busy||picking} onClick={onClose}>{t("common.cancel")}</button><button className="btn btn-primary" disabled={busy||picking} onClick={()=>void save()}>{busy?<Spinner/>:<Save size={14}/>} {t("common.save")}</button></>}>
    <div className="schedule-rule-form"><ErrorNotice error={error}/><fieldset disabled={busy}><legend><Moon size={16}/>{t("schedule.timeGroup")}</legend>
      <Field label={t("schedule.name")}><input autoFocus maxLength={100} value={draft.name} onChange={event=>patch({name:event.target.value})}/></Field>
      <div className="form-2"><Field label={t("schedule.start")}><input type="time" value={draft.startTime} onChange={event=>patch({startTime:event.target.value})}/></Field><Field label={`${t("schedule.end")}${overnight?` · ${t("schedule.nextDay")}`:""}`}><input type="time" value={draft.endTime} onChange={event=>patch({endTime:event.target.value})}/></Field></div>
      <div className="schedule-repeat"><span className="field-label">{t("schedule.repeat")}</span><div className="actions">{[["daily",[1,2,3,4,5,6,7]],["weekdays",[1,2,3,4,5]],["weekend",[6,7]]].map(([label,days])=><button type="button" className="btn btn-sm" key={String(label)} onClick={()=>patch({daysOfWeek:days as number[]})}>{t(`schedule.${label}`)}</button>)}</div><div className="schedule-weekdays">{[1,2,3,4,5,6,7].map(day=><button type="button" aria-pressed={draft.daysOfWeek.includes(day)} className={`schedule-day ${draft.daysOfWeek.includes(day)?"selected":""}`} key={day} onClick={()=>patch({daysOfWeek:draft.daysOfWeek.includes(day)?draft.daysOfWeek.filter(value=>value!==day):[...draft.daysOfWeek,day]})}>{t(`schedule.day${day}`)}</button>)}</div><p className="field-hint">{t("schedule.crossHint")}</p></div>
      <Toggle label={t("schedule.enabled")} checked={draft.enabled} onChange={enabled=>patch({enabled})}/>
    </fieldset>
    <fieldset disabled={busy}><legend>{t("schedule.scopeGroup")}</legend><div className="form-2"><Field label={t("schedule.scope")}><select value={draft.scopeKind} onChange={event=>patch({scopeKind:event.target.value as ScheduleRuleInput["scopeKind"],scopeValue:""})}>{["all","project","folder"].map(kind=><option key={kind} value={kind}>{t(`schedule.${kind}`)}</option>)}</select></Field><Field label={t("schedule.sort")}><select value={draft.sortOrder} onChange={event=>patch({sortOrder:event.target.value as ScheduleRuleInput["sortOrder"]})}>{["shortest_first","newest_first","oldest_first","failed_first"].map(order=><option key={order} value={order}>{t(`schedule.sort.${order}`)}</option>)}</select></Field></div>
      {draft.scopeKind==="project"&&<Field label={t("schedule.projectName")}><select value={draft.scopeValue} onChange={event=>patch({scopeValue:event.target.value})}><option value="">{t("common.choose")}</option>{projects.map(project=><option key={project.id} value={project.id}>{project.id==="default"?t("library.unassigned"):project.name}</option>)}</select></Field>}
      {draft.scopeKind==="folder"&&<Field label={t("schedule.folderPath")}><div className="input-action"><input value={draft.scopeValue} onChange={event=>patch({scopeValue:event.target.value})}/><button type="button" className="btn" disabled={picking} title={t("schedule.folderPath")} onClick={()=>void pickFolder()}>{picking?<Spinner/>:<FolderOpen size={15}/>}</button></div></Field>}
      <Toggle label={t("schedule.includeFailed")} checked={draft.includeFailed} onChange={includeFailed=>patch({includeFailed})}/>
      <Toggle label={t("schedule.override")} hint={t("schedule.overrideHint")} checked={draft.overrideModelEnabled} onChange={overrideModelEnabled=>patch({overrideModelEnabled})}/>
      {draft.overrideModelEnabled&&<RoutingSettings stages={["overview","detail","merge"]} title={t("schedule.override")} description={t("schedule.overrideHint")} value={draft.overrideRouting} providers={providers} onChange={overrideRouting=>patch({overrideRouting})} onManage={()=>{onClose();onNavigate("settings:providers");}}/>}
      <Field label={t("schedule.workers")}><select value={draft.overrideVlmWorkers??""} onChange={event=>patch({overrideVlmWorkers:event.target.value?Number(event.target.value):null})}><option value="">{t("schedule.followGlobal")}</option>{[1,2,3,4,5,6,7,8,9,10].map(value=><option key={value} value={value}>{value}</option>)}</select></Field>
    </fieldset>
    <fieldset disabled={busy}><legend>{t("schedule.budgetGroup")}</legend><div className="form-2">{(["maxVideosPerRun","maxTokensPerRun","maxCostRmbPerRun","consecutiveFailLimit"] as const).map((key,index)=><Field key={key} label={t(["schedule.maxVideos","schedule.maxTokens","schedule.maxCost","schedule.maxFails"][index])}><input type="number" min={0} step={key==="maxCostRmbPerRun" ? .01 : 1} max={key==="maxCostRmbPerRun"?1000000000:Number.MAX_SAFE_INTEGER} value={Number.isNaN(draft[key])?"":draft[key]} onChange={event=>patch({[key]:event.target.value===""?Number.NaN:Number(event.target.value)})}/></Field>)}</div><p className="field-hint">{t("schedule.zero")}</p><p className="info-callout">{t("schedule.budgetHint")}</p></fieldset></div>
  </Modal>;
}
