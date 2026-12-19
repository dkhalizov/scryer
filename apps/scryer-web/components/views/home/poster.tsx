import { useState } from "react";
import { TitlePoster } from "@/components/title-poster";
import { useTranslate } from "@/lib/context/translate-context";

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
  const showImage = Boolean(src) && !failed;
  const facetTag = facet ? FACET_TAG[facet.toUpperCase()] : undefined;
  const tag = !small ? facetTag : undefined;
  // Titles without artwork get a typographic cover in their media-type colour.
  const coverClass = showImage ? "" : (facetTag?.[1] ?? "t-none");
  const classes = ["nx-poster", coverClass, small ? "small" : "", dim ? "dim" : "", missing ? "missing" : ""]
    .filter(Boolean)
    .join(" ");

  return (
    <div className={classes}>
      {tag ? <span className={`tag ${tag[1]}`}>{t(tag[0])}</span> : null}
      {showImage ? (
        <TitlePoster src={src} alt="" onError={() => setFailed(true)} />
      ) : (
        <span className="cover">{name}</span>
      )}
    </div>
  );
}

// Some fields carry the enum (SERIES), others its string form (series).
export function facetView(facet: string | null | undefined) {
  const value = facet?.toUpperCase();
  if (value === "SERIES") return "series";
  if (value === "ANIME") return "anime";
  return "movies";
}
