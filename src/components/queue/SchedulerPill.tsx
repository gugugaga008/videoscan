import { useEffect, useMemo, useState } from "react";
import { Moon } from "lucide-react";
import type { SchedulerStatus } from "../../types";
import { useI18n } from "../../i18n";
import { scheduleMessages } from "./scheduleMessages";

export function SchedulerPill({status,onClick}:{status:SchedulerStatus|null;onClick:()=>void}){
  const {t,language}=useI18n(scheduleMessages);
  const [now,setNow]=useState(Date.now);
  const receivedAt=useMemo(()=>Date.now(),[status]);
  useEffect(()=>{if(!status?.activeRun)return;setNow(Date.now());const timer=setInterval(()=>setNow(Date.now()),1000);return()=>clearInterval(timer);},[status?.activeRun?.id]);
  if(!status||(!status.enabledRuleCount&&!status.activeRun))return null;
  const seconds=status.remainingWindowSec===null?null:Math.max(0,status.remainingWindowSec-Math.floor((now-receivedAt)/1000));
  const remaining=seconds===null?null:`${Math.floor(seconds/3600)}h${String(Math.floor(seconds%3600/60)).padStart(2,"0")}m`;
  const next=status.nextTriggerAt?new Date(status.nextTriggerAt):null;
  const nextTime=next&&!Number.isNaN(next.getTime())?next.toLocaleTimeString(language,{hour:"2-digit",minute:"2-digit"}):null;
  const label=status.activeRun?(status.activeRun.status!=="running"?t("schedule.winding"):remaining?t("schedule.pillActive",{time:remaining}):t("schedule.pillManual")):nextTime?t("schedule.pillIdle",{time:nextTime}):t("schedule.standby",{count:status.enabledRuleCount});
  const hint=status.activeRun?`${status.activeRun.ruleName} · ${status.activeRun.stopReason||label}`:`${next?.toLocaleString(language)??label} · ${status.nextRuleName??""}`;
  return <button className={`scheduler-pill ${status.activeRun?"running":"standby"}`} onClick={onClick} title={hint}><Moon size={12}/><span>{label}</span>{status.activeRun&&<i aria-hidden="true"/>}</button>;
}
