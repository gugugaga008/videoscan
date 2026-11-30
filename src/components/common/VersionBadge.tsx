import { useEffect, useState } from "react";
import { api } from "../../api";
let versionRequest: Promise<string> | undefined;
export function VersionBadge() {
  const [version,setVersion]=useState("");
  useEffect(()=>{let disposed=false;versionRequest??=api.getAppVersion();void versionRequest.then(value=>{if(!disposed)setVersion(value);}).catch(()=>{versionRequest=undefined;});return()=>{disposed=true;};},[]);
  return <span className="version-pill" data-tauri-drag-region>{version?`v${version}`:"…"}</span>;
}
