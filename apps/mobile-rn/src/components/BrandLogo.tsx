import Svg, {
  Circle,
  Defs,
  LinearGradient,
  Path,
  RadialGradient,
  Rect,
  Stop,
} from "react-native-svg";

interface BrandLogoProps {
  size?: number;
}

/**
 * Official AetherDesk Spatial Portal Prism brand mark for iOS & Android (`assets/icon/aether-desk.svg`).
 */
export function BrandLogo({ size = 24 }: BrandLogoProps) {
  return (
    <Svg width={size} height={size} viewBox="0 0 512 512">
      <Defs>
        <LinearGradient id="mobBg" x1="0" y1="0" x2="1" y2="1">
          <Stop offset="0%" stopColor="#0C1428" />
          <Stop offset="55%" stopColor="#132245" />
          <Stop offset="100%" stopColor="#1D4ED8" />
        </LinearGradient>
        <RadialGradient id="mobGlow" cx="50%" cy="26%" r="58%">
          <Stop offset="0%" stopColor="#38BDF8" stopOpacity="0.38" />
          <Stop offset="100%" stopColor="#38BDF8" stopOpacity="0" />
        </RadialGradient>
        <LinearGradient id="mobLeftWing" x1="0" y1="0" x2="0" y2="1">
          <Stop offset="0%" stopColor="#F0F9FF" />
          <Stop offset="100%" stopColor="#7DD3FC" />
        </LinearGradient>
        <LinearGradient id="mobRightWing" x1="0" y1="0" x2="1" y2="1">
          <Stop offset="0%" stopColor="#38BDF8" />
          <Stop offset="100%" stopColor="#2563EB" />
        </LinearGradient>
      </Defs>
      <Rect x="16" y="16" width="480" height="480" rx="112" fill="url(#mobBg)" />
      <Rect x="16" y="16" width="480" height="480" rx="112" fill="url(#mobGlow)" />
      <Path d="M256 108 L128 398 L192 398 L256 242 Z" fill="url(#mobLeftWing)" />
      <Path d="M256 108 L384 398 L320 398 L256 242 Z" fill="url(#mobRightWing)" />
      <Rect x="204" y="302" width="104" height="34" rx="17" fill="#E8F6FF" fillOpacity="0.96" />
      <Circle cx="256" cy="319" r="9.5" fill="#0284C7" />
    </Svg>
  );
}
