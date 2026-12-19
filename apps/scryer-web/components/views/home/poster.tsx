import { useState } from "react";
import { TitlePoster } from "@/components/title-poster";
import { useTranslate } from "@/lib/context/translate-context";

// Typographic covers for titles without artwork: a stable colour per title.
const COVERS = [
  ["#ffd23f", "#141414"],
  ["#0f3a5c", "#ffffff"],
  ["#2f6b3f", "#ffffff"],
  ["#ff5a36", "#141414"],
  ["#5a3d9a", "#ffffff"],
  ["#e9e4d8", "#141414"],
  ["#1f2a2e", "#ffd23f"],
  ["#ff9fc8", "#141414"],
] as const;

function coverFor(name: string) {
  let hash = 0;
  for (const char of name) hash = (hash * 31 + char.charCodeAt(0)) >>> 0;
  return COVERS[hash % COVERS.length];
}

const FACET_TAG: Record<string, [string, string]> = {
  MOVIE: ["home.facet.movie", "t-movie"],
  SERIES: ["home.facet.series", "t-series"],
  ANIME: ["home.facet.anime", "t-anime"],
};

export function NextPoster({
  name,
  src,
  facet,
  small = false,
  dim = false,
  missing = false,
}: {
  name: string;
  src?: string | null;
  facet?: string | null;
  small?: boolean;
  dim?: boolean;
  missing?: boolean;
}) {
  const t = useTranslate();
  const [failed, setFailed] = useState(false);
  const [bg, fg] = coverFor(name);
  const showImage = Boolean(src) && !failed;
  const tag = !small && facet ? FACET_TAG[facet] : undefined;
  const classes = ["nx-poster", small ? "small" : "", dim ? "dim" : "", missing ? "missing" : ""]
    .filter(Boolean)
    .join(" ");

  return (
    <div className={classes} style={showImage ? undefined : { background: bg, color: fg }}>
      {tag ? <span className={`tag ${tag[1]}`}>{t(tag[0])}</span> : null}
      {showImage ? (
        <TitlePoster src={src} alt="" onError={() => setFailed(true)} />
      ) : (
        <span className="cover">{name}</span>
      )}
    </div>
  );
}

export function facetView(facet: string | null | undefined) {
  if (facet === "SERIES") return "series";
  if (facet === "ANIME") return "anime";
  return "movies";
}
