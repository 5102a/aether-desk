import QRCode from "qrcode";
import { useMemo } from "react";
import Svg, { Path, Rect } from "react-native-svg";

interface QrMatrixSvgProps {
  value: string;
  size?: number;
  quietZone?: number;
  fgColor?: string;
  bgColor?: string;
}

/**
 * Pure vector QR matrix rendered via `qrcode` + `react-native-svg`.
 * Emits a single combined SVG `<Path>` for razor-sharp scanning across all DPRs.
 */
export function QrMatrixSvg({
  value,
  size = 192,
  quietZone = 2,
  fgColor = "#0B1220",
  bgColor = "#FFFFFF",
}: QrMatrixSvgProps) {
  const { totalSize, pathData } = useMemo(() => {
    const qr = QRCode.create(value, { errorCorrectionLevel: "M" });
    const count = qr.modules.size;
    const data = qr.modules.data;
    const parts: string[] = [];

    for (let row = 0; row < count; row++) {
      for (let col = 0; col < count; col++) {
        if (data[row * count + col]) {
          const x = col + quietZone;
          const y = row + quietZone;
          parts.push(`M${x} ${y}h1v1h-1z`);
        }
      }
    }

    return {
      totalSize: count + quietZone * 2,
      pathData: parts.join(""),
    };
  }, [value, quietZone]);

  return (
    <Svg width={size} height={size} viewBox={`0 0 ${totalSize} ${totalSize}`}>
      <Rect x={0} y={0} width={totalSize} height={totalSize} fill={bgColor} />
      <Path d={pathData} fill={fgColor} />
    </Svg>
  );
}
