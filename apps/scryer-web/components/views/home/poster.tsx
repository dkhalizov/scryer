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
  dim = false,
}: {
  name: string;
  src?: string | null;
  facet?: string | null;
  dim?: boolean;
}) {
  const t = useTranslate();
  const [failed, setFailed] = useState(false);
  const showImage = Boolean(src) && !failed;
  const facetTag = facet ? FACET_TAG[facet.toUpperCase()] : undefined;
  // Titles without artwork get a typographic cover in their media-type colour.
  const coverClass = showImage ? "" : (facetTag?.[1] ?? "t-none");
  const classes = ["nx-poster", coverClass, dim ? "dim" : ""].filter(Boolean).join(" ");

  return (
    <div className={classes}>
      {facetTag ? <span className={`tag ${facetTag[1]}`}>{t(facetTag[0])}</span> : null}
      {showImage ? (
        <TitlePoster src={src} alt="" onError={() => setFailed(true)} />
      ) : (
        <span className="cover">{name}</span>
      )}
    </div>
  );
}

/** The media type as a coloured dot, for rows that have no artwork to show. */
export function FacetPip({ facet }: { facet: string | null | undefined }) {
  const t = useTranslate();
  const facetTag = facet ? FACET_TAG[facet.toUpperCase()] : undefined;
  return facetTag ? <span role="img" aria-label={t(facetTag[0])} className={`nx-pip ${facetTag[1]}`} /> : null;
}
