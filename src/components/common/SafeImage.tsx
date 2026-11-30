import { useState, type ImgHTMLAttributes, type ReactNode } from "react";
import { ImageOff } from "lucide-react";

export interface SafeImageProps extends ImgHTMLAttributes<HTMLImageElement> {
  fallback?: ReactNode;
}
/** No broken image is ever painted, including while a new URL is being decoded. */
export function SafeImage({ src, alt = "", fallback, onError, onLoad, style, ...props }: SafeImageProps) {
  const [state,setState]=useState<{src:string|undefined;status:"loading"|"loaded"|"error"}>({src,status:"loading"});
  const status=state.src===src?state.status:"loading";
  if(!src || status==="error")return <>{fallback ?? <span className={`safe-image-fallback ${props.className??""}`} role="img" aria-label={alt}><ImageOff size={24} aria-hidden="true"/></span>}</>;
  return <img {...props} alt={alt} src={src} style={{...style,visibility:status==="loaded"?style?.visibility:"hidden"}} onLoad={event=>{setState({src,status:"loaded"});onLoad?.(event);}} onError={event=>{setState({src,status:"error"});onError?.(event);}}/>;
}
