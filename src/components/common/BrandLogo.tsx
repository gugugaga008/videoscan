import { useId } from "react";

export function BrandLogo({ size = 24 }: { size?: number }) {
  const id = useId().replace(/:/g, "");
  return <svg width={size} height={size} viewBox="0 0 64 64" fill="none" aria-hidden="true" className="brand-logo">
    <defs>
      <linearGradient id={`${id}-bg`} x1="6" y1="6" x2="58" y2="58" gradientUnits="userSpaceOnUse"><stop stopColor="#0ea5e9"/><stop offset=".55" stopColor="#4f46e5"/><stop offset="1" stopColor="#7c3aed"/></linearGradient>
      <linearGradient id={`${id}-beam`} x1="12" y1="48" x2="52" y2="16" gradientUnits="userSpaceOnUse"><stop stopColor="#38bdf8"/><stop offset=".5" stopColor="#fde047"/><stop offset="1" stopColor="#fff"/></linearGradient>
    </defs>
    <rect x="4" y="4" width="56" height="56" rx="15" fill={`url(#${id}-bg)`}/>
    <path d="M16 23V17C16 15.895 16.895 15 18 15H24M40 49H46C47.105 49 48 48.105 48 47V41" stroke="white" strokeWidth="3.2" strokeLinecap="round"/>
    <path d="M40 15H46C47.105 15 48 15.895 48 17V23M16 41V47C16 48.105 16.895 49 18 49H24" stroke="white" strokeWidth="3.2" strokeLinecap="round" opacity=".85"/>
    <path d="M26 23.5L39 32L26 40.5V23.5Z" fill="white" opacity=".92"/>
    <path d="M14 44L50 20" stroke={`url(#${id}-beam)`} strokeWidth="2.6" strokeLinecap="round"/>
    <path d="M47 11L48.7 15.3L53 17L48.7 18.7L47 23L45.3 18.7L41 17L45.3 15.3L47 11Z" fill="#fde047"/>
  </svg>;
}
