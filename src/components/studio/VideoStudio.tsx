import type {VideoRecord} from '../../types';
import {useI18n} from '../../i18n';
// M4 provides the navigation boundary; the five studio modes are delivered in M5.
export interface VideoStudioProps { video:VideoRecord; onBack:()=>void; onRefresh:()=>Promise<void>; onNotify:(message:string)=>void; initialSeek?:number }
export function VideoStudio({video,onBack}:VideoStudioProps){const{t}=useI18n();return <section className="main-view"><header className="page-topbar"><button className="btn" onClick={onBack}>{t('common.back')}</button><h1>{video.filename}</h1></header></section>;}
