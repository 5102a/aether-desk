import { useId } from "react";

interface BrandLogoProps {
  size?: number;
  className?: string;
}

/**
 * Official AetherDesk Spatial Portal Prism brand mark (`assets/icon/aether-desk.svg`).
 */
export function BrandLogo({ size = 20, className }: BrandLogoProps) {
  const uid = useId().replace(/:/g, "");
  return (
    <svg
      xmlns="http://www.w3.org/2000/svg"
      viewBox="0 0 512 512"
      width={size}
      height={size}
      className={className}
      aria-hidden="true"
    >
      <defs>
        <linearGradient id={`bg-${uid}`} x1="0" y1="0" x2="1" y2="1">
          <stop offset="0%" stopColor="#0C1428" />
          <stop offset="55%" stopColor="#132245" />
          <stop offset="100%" stopColor="#1D4ED8" />
        </linearGradient>
        <radialGradient id={`glow-${uid}`} cx="50%" cy="26%" r="58%">
          <stop offset="0%" stopColor="#38BDF8" stopOpacity="0.38" />
          <stop offset="100%" stopColor="#38BDF8" stopOpacity="0" />
        </radialGradient>
        <linearGradient id={`lw-${uid}`} x1="0" y1="0" x2="0" y2="1">
          <stop offset="0%" stopColor="#F0F9FF" />
          <stop offset="100%" stopColor="#7DD3FC" />
        </linearGradient>
        <linearGradient id={`rw-${uid}`} x1="0" y1="0" x2="1" y2="1">
          <stop offset="0%" stopColor="#38BDF8" />
          <stop offset="100%" stopColor="#2563EB" />
        </linearGradient>
        <linearGradient id={`rim-${uid}`} x1="0" y1="0" x2="0" y2="1">
          <stop offset="0%" stopColor="#FFFFFF" stopOpacity="0.34" />
          <stop offset="100%" stopColor="#FFFFFF" stopOpacity="0.05" />
        </linearGradient>
      </defs>
      <rect x="16" y="16" width="480" height="480" rx="112" fill={`url(#bg-${uid})`} />
      <rect x="16" y="16" width="480" height="480" rx="112" fill={`url(#glow-${uid})`} />
      <rect
        x="20"
        y="20"
        width="472"
        height="472"
        rx="108"
        fill="none"
        stroke={`url(#rim-${uid})`}
        strokeWidth="6"
      />
      <path d="M256 108 L128 398 L192 398 L256 242 Z" fill={`url(#lw-${uid})`} />
      <path d="M256 108 L384 398 L320 398 L256 242 Z" fill={`url(#rw-${uid})`} />
      <rect x="204" y="302" width="104" height="34" rx="17" fill="#E8F6FF" fillOpacity="0.96" />
      <circle cx="256" cy="319" r="9.5" fill="#0284C7" />
    </svg>
  );
}
