import type { CSSProperties } from "react";
import { blake3 } from "@noble/hashes/blake3.js";

export type ArtworkFallbackTone = "MOVIE" | "SERIES" | "ANIME" | "neutral";

// A missing cover is a blank rental case: one flat, deep colour per title,
// leaning to the facet's hue, so a shelf of blanks still tells cases apart.
const ARTWORK_FALLBACK_TONES: Record<
  ArtworkFallbackTone,
  { hue: number; spread: number; saturation: [number, number] }
> = {
  MOVIE: { hue: 172, spread: 18, saturation: [22, 34] },
  SERIES: { hue: 210, spread: 18, saturation: [22, 34] },
  ANIME: { hue: 330, spread: 18, saturation: [20, 32] },
  neutral: { hue: 36, spread: 14, saturation: [4, 10] },
};

const ARTWORK_FALLBACK_TEXT_ENCODER = new TextEncoder();

function fromByte(byte: number, min: number, max: number) {
  return min + (byte / 255) * (max - min);
}

export function artworkFallbackStyle(
  seed: string,
  tone: ArtworkFallbackTone,
): CSSProperties {
  const digest = blake3(
    ARTWORK_FALLBACK_TEXT_ENCODER.encode(seed.trim().toLocaleLowerCase()),
  );
  const toneConfig = ARTWORK_FALLBACK_TONES[tone];
  const hue =
    toneConfig.hue + fromByte(digest[0], -toneConfig.spread, toneConfig.spread);
  const normalizedHue = ((Math.round(hue) % 360) + 360) % 360;
  const saturation = Math.round(
    fromByte(digest[1], toneConfig.saturation[0], toneConfig.saturation[1]),
  );
  const lightness = Math.round(fromByte(digest[2], 14, 22));
  return {
    backgroundColor: `hsl(${normalizedHue} ${saturation}% ${lightness}%)`,
  };
}
