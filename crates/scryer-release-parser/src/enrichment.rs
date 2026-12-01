use crate::lex::{SeparatorKind, Token};
use crate::model::{
    AudioCodec, ExternalIdSource, MetadataEnrichment, ParsedExternalId, ParsedReleaseMetadata,
    ReleaseParseCandidate, ReleaseSource, VideoCodec,
};
use crate::trash_guides;

#[derive(Clone, Copy, PartialEq)]
enum LanguageScope {
    Auto,
    Audio,
    Subtitle,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedAudio {
    codec: &'static str,
    channels: Option<String>,
}

const LANG_AUDIO_MARKERS: &[&str] = &[
    "AUDIO",
    "DUB",
    "DUBS",
    "DUBBED",
    "DUAL",
    "DUAL-AUDIO",
    "DUALAUDIO",
    "DUALDUB",
    "DUALDUBBED",
    "DUB-LANG",
];

const LANG_SUBTITLE_MARKERS: &[&str] = &[
    "SUB",
    "SUBS",
    "SUBBED",
    "SUBTITLE",
    "SUBTITLES",
    "VOST",
    "VOSTFR",
    "CC",
];

const DUB_ONLY_MARKERS: &[&str] = &["DUB", "DUBS", "DUBBED"];
const HARDCODED_SUBTITLE_MARKERS: &[&str] = &["HC", "HARDCODED", "HARDSUBBED", "HARDSUB"];

pub(crate) fn parse_revision_token(token: &str) -> Option<(i32, bool)> {
    let (suffix, repack) = token
        .strip_prefix("REPACK")
        .or_else(|| token.strip_prefix("RERIP")) // fork (P30a): RERIP<n>, as the arrs' `rerip\d?`
        .map(|suffix| (suffix, true))
        .or_else(|| token.strip_prefix("PROPER").map(|suffix| (suffix, false)))?;
    let revision = if suffix.is_empty() {
        1
    } else {
        if !suffix.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        suffix.parse::<i32>().ok().filter(|value| *value > 0)?
    };
    Some((revision, repack))
}

pub(crate) fn enrich_candidate(
    tokens: &[Token],
    candidate: &ReleaseParseCandidate,
    raw_input: &str,
) -> MetadataEnrichment {
    let scoped_tokens = metadata_tokens_for_candidate(tokens, candidate);
    let mut normalized_tokens = scoped_tokens
        .iter()
        .map(|(_, token)| token.normalized.clone())
        .collect::<Vec<_>>();
    // fork (P39): `0,Ing` (comma-glued list) and `2xUkr` (track multiplier) name a language.
    for (slot, (_, token)) in normalized_tokens.iter_mut().zip(&scoped_tokens) {
        if let Some(atom) = glued_language_atom(token) {
            *slot = atom;
        }
    }

    let mut enrichment = MetadataEnrichment::default();
    let stereo = crate::stereoscopy::analyze_candidate(tokens, candidate);
    enrichment.stereoscopy = stereo.metadata;
    enrichment.stereo_evidence = stereo.evidence;
    enrichment.parse_hints.extend(stereo.hints);
    let mut language_context = LanguageScope::Auto;
    let mut saw_bare_hdr = false;

    if let Some(tmdb_id) = parse_tmdb_id_from_tokens(&normalized_tokens) {
        enrichment.tmdb_id = Some(tmdb_id.to_string());
        enrichment.external_ids.push(ParsedExternalId {
            source: ExternalIdSource::Tmdb,
            value: tmdb_id.to_string(),
        });
    }

    let mut index = 0usize;
    while index < normalized_tokens.len() {
        let token = normalized_tokens[index].as_str();
        let next = normalized_tokens.get(index + 1).map(String::as_str);
        let technical_next = scoped_tokens
            .get(index + 1)
            .and_then(|(next_index, next_token)| {
                let (token_index, token) = scoped_tokens[index];
                (next_index == &(token_index + 1)
                    && token.group_id == next_token.group_id
                    && token.bracket_depth == next_token.bracket_depth)
                    .then_some(next_token.normalized.as_str())
            });

        if let Some((mut revision, is_repack)) = parse_revision_token(token) {
            let mut previous = index;
            while previous > 0 {
                let (left_index, left) = scoped_tokens[previous - 1];
                let (right_index, right) = scoped_tokens[previous];
                // fork (P44): the arrs' RealRegex is case-sensitive
                if left.raw != "REAL"
                    || left_index + 1 != right_index
                    || left.group_id != right.group_id
                    || left.bracket_depth != right.bracket_depth
                {
                    break;
                }
                revision = revision.saturating_add(1);
                previous -= 1;
            }
            enrichment.revision = enrichment.revision.max(revision);
            enrichment.is_proper_upload = true;
            enrichment.is_repack |= is_repack;
            index += 1;
            continue;
        }

        if let Some(version) = parse_anime_version(token) {
            enrichment.anime_version = Some(version);
            enrichment.is_proper_upload = true;
            index += 1;
            continue;
        }

        if matches!(token, "KORSUB" | "KORSUBS") {
            enrichment.is_hardcoded_subs = true;
            push_unique(&mut enrichment.languages_subtitles, "kor");
            language_context = LanguageScope::Subtitle;
            index += 1;
            continue;
        }

        if HARDCODED_SUBTITLE_MARKERS.contains(&token) {
            enrichment.is_hardcoded_subs = true;
            index += 1;
            continue;
        }

        // fork (P36a): Radarr also flags SUBBED and any \w+SUBS? word that is not
        // SOFT/MULTI/HORRIBLE. No `continue`: SUBBED still sets the subtitle scope below.
        if token == "SUBBED"
            || token
                .strip_suffix("SUBS")
                .or_else(|| token.strip_suffix("SUB"))
                .is_some_and(|prefix| {
                    !prefix.is_empty()
                        && prefix.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                        && !["SOFT", "MULTI", "HORRIBLE"].iter().any(|w| prefix.ends_with(w))
                })
        {
            enrichment.is_hardcoded_subs = true;
        }

        // The first edition in the name is kept, except that an alternate cut
        // named later replaces an edition that is not one: a theatrical or
        // remastered release that also carries an alternate ending is still
        // an alternate cut.
        if enrichment
            .edition
            .as_deref()
            .is_none_or(|current| !is_alternate_cut_edition(current))
            && let Some((edition, consumed)) = parse_edition_at(&normalized_tokens, index)
            && (enrichment.edition.is_none() || is_alternate_cut_edition(&edition))
        {
            enrichment.edition = Some(edition);
            index += consumed;
            continue;
        }

        if matches!(
            token,
            "BD25" | "BD50" | "BD66" | "BD100" | "BDMV" | "BDISO" | "BRDISK"
        ) {
            enrichment.is_bd_disk = true;
            index += 1;
            continue;
        }

        if token == "COMPLETE"
            && (next.is_some_and(|value| matches!(value, "BLURAY" | "BLU"))
                || (next == Some("UHD")
                    && normalized_tokens
                        .get(index + 2)
                        .is_some_and(|value| matches!(value.as_str(), "BLURAY" | "BLU"))))
        {
            enrichment.is_bd_disk = true;
            index += 1;
            continue;
        }

        if token == "AI" && next == Some("ENHANCED") {
            enrichment.is_ai_enhanced = true;
            index += 2;
            continue;
        }

        if matches!(token, "AIENHANCED" | "RIFE") {
            enrichment.is_ai_enhanced = true;
            index += 1;
            continue;
        }

        if matches!(token, "DUAL" | "DUALAUDIO" | "DUAL-AUDIO") {
            enrichment.is_dual_audio = true;
            language_context = LanguageScope::Audio;
            index += 1;
            continue;
        }

        // A multi-audio marker says several audio tracks ship, the original
        // language among them. Which others is group-specific: French groups
        // mean French, German groups German, and only some mean English. It
        // names no language, so the token keeps its usual handling below.
        if matches!(token, "MULTIAUDIO" | "MULTI-AUDIO")
            || (token == "MULTI"
                && !technical_next.is_some_and(|value| {
                    matches!(value, "SUB" | "SUBS" | "SUBTITLE" | "SUBTITLES" | "SUBBED")
                }))
        {
            enrichment.is_multi_audio = true;
        }

        // fork (P27b): an explicit Original marker names the original-language track.
        if matches!(token, "ORIGINAL" | "ORIG") {
            enrichment.is_original_audio = true;
            index += 1;
            continue;
        }

        // fork (P27e): `ENG+RUS`, `2xUKR+ENG`: the lexer keeps '+', so split it here.
        if token.contains('+') {
            let raw = &scoped_tokens[index].1.raw;
            let atoms: Option<Vec<&'static str>> = token
                .split('+')
                .zip(raw.split('+'))
                .map(|(atom, raw_atom)| {
                    let atom = strip_language_multiplier(atom);
                    parse_language_hint(atom).filter(|_| language_token_case_ok(atom, raw_atom))
                })
                .collect();
            if let Some(atoms) = atoms.filter(|atoms| atoms.len() > 1) {
                for language in atoms {
                    if language_context == LanguageScope::Subtitle {
                        push_unique(&mut enrichment.languages_subtitles, language);
                    } else {
                        push_unique(&mut enrichment.languages_audio, language);
                    }
                }
                index += 1;
                continue;
            }
        }

        if is_10bit_token(token) {
            enrichment.is_10bit = true;
            index += 1;
            continue;
        }
        if token == "10" && technical_next.is_some_and(|value| matches!(value, "BIT" | "BITS")) {
            enrichment.is_10bit = true;
            index += 2;
            continue;
        }

        if token == "UNCENSORED" {
            enrichment.is_uncensored = true;
            index += 1;
            continue;
        }

        if DUB_ONLY_MARKERS.contains(&token) {
            enrichment.is_dubs_only = true;
            // Keep scanning this token so markers like "DUB ENG" establish
            // audio-language context for the following language token.
        }

        if token == "ATMOS" {
            enrichment.is_atmos = true;
            index += 1;
            continue;
        }

        if token == "VOSTFR" {
            language_context = LanguageScope::Subtitle;
            push_unique(&mut enrichment.languages_subtitles, "fra");
            enrichment
                .parse_hints
                .push("enrichment:subtitle_vostfr".to_string());
            index += 1;
            continue;
        }

        if let Some(scope) = has_language_context_token(token) {
            language_context = scope;
            enrichment.parse_hints.push(format!(
                "enrichment:language_context={}",
                match scope {
                    LanguageScope::Auto => "auto",
                    LanguageScope::Audio => "audio",
                    LanguageScope::Subtitle => "subtitle",
                }
            ));
            index += 1;
            continue;
        }

        if let Some(language) = parse_language_hint(token).filter(|_| {
            language_token_case_ok(token, &scoped_tokens[index].1.raw)
                && !(token == "ES"
                    && index > 0
                    && scoped_tokens[index - 1].1.normalized == "DTS")
        }) {
            // The context scan only sees markers *before* a language token
            // ("SUB ENG"), but the dominant anime order is language-first:
            // "[ENG-Sub]", "Eng Subs". A language read under no context whose
            // next token is a subtitle marker names the subtitle track, not an
            // audio track — claiming English audio here sends the release
            // through grab scoring as dubbed, and import's real audio probe
            // then terminally rejects every copy. `Hardsub` names burned-in
            // subtitles the same way ("Ukr Hardsub"). `HC` does not: scene
            // `KOREAN.HC` is Korean audio with burned-in English subtitles.
            let scope = match language_context {
                // fork (P27c): VF/VFF/VFQ/VFI/TRUEFRENCH name the French dub, so
                // a MULTI or VOSTFR context before them does not make them subs.
                _ if matches!(token, "VF" | "VF2" | "VFF" | "VFQ" | "VFI" | "TRUEFRENCH") => {
                    LanguageScope::Audio
                }
                LanguageScope::Auto
                    if next.is_some_and(|value| {
                        LANG_SUBTITLE_MARKERS.contains(&value)
                            || matches!(value, "HARDSUB" | "HARDSUBBED")
                    }) =>
                {
                    LanguageScope::Subtitle
                }
                scope => scope,
            };
            match scope {
                LanguageScope::Subtitle => {
                    push_unique(&mut enrichment.languages_subtitles, language)
                }
                LanguageScope::Audio | LanguageScope::Auto => {
                    push_unique(&mut enrichment.languages_audio, language)
                }
            }
            index += 1;
            continue;
        }

        language_context = LanguageScope::Auto;

        if matches!(token, "DOVI" | "DV") || (token == "DOLBY" && next == Some("VISION")) {
            // Dolby Vision alone (profile 5) has no fallback layer; an
            // explicit HDR10/HDR10+ token is what marks a non-DV-compatible
            // base. The quality gates rely on this distinction.
            enrichment.is_dolby_vision = true;
            enrichment.detected_hdr = true;
            index += usize::from(token == "DOLBY") + 1;
            continue;
        }

        if matches!(
            token,
            "HDR" | "HDR10" | "HDR10PLUS" | "HDR10+" | "HDR10P" | "HDRVIVID" | "HLG"
        ) {
            enrichment.detected_hdr = true;
            if token == "HDR" {
                saw_bare_hdr = true;
            }
            if token == "HDR10" {
                enrichment.has_hdr_fallback = true;
            }
            if matches!(token, "HDR10PLUS" | "HDR10+" | "HDR10P") {
                enrichment.is_hdr10plus = true;
                enrichment.has_hdr_fallback = true;
            }
            if token == "HLG" {
                enrichment.is_hlg = true;
            }
            index += 1;
            continue;
        }

        let (video_codec, video_encoding) = parse_video(token);
        if enrichment.video_codec.is_none() {
            enrichment.video_codec = video_codec
                .or_else(|| parse_split_video_codec(token, technical_next).map(str::to_string));
        }
        if enrichment.video_encoding.is_none() {
            enrichment.video_encoding = video_encoding
                .or_else(|| parse_split_video_encoding(token, technical_next).map(str::to_string));
        }

        if let Some((audio, consumed)) = parse_split_audio_at(&normalized_tokens, index) {
            record_audio(&mut enrichment, &audio);
            index += consumed;
            continue;
        }

        if let Some(audio) = parse_audio(token, next) {
            record_audio(&mut enrichment, &audio);
            fill_following_audio_channels(&mut enrichment, &normalized_tokens, index, audio.codec);
        }

        index += 1;
    }

    if let Some(version) = candidate
        .projected
        .anime_version
        .filter(|version| *version > 1)
        .or_else(|| {
            candidate
                .projected
                .episode
                .as_ref()
                .and_then(|episode| episode.raw.as_deref())
                .and_then(extract_trailing_version)
        })
    {
        enrichment.anime_version.get_or_insert(version);
        enrichment.is_proper_upload = true;
    }

    // "DV HDR" / "DoVi HDR" advertises a Dolby Vision release with an HDR10
    // base layer, in either token order; a bare HDR token without DV carries
    // no fallback meaning.
    if saw_bare_hdr && enrichment.is_dolby_vision {
        enrichment.has_hdr_fallback = true;
    }

    enrichment.fps = parse_fps(raw_input);
    if enrichment.fps.is_some_and(|value| value > 120.0) {
        enrichment.is_ai_enhanced = true;
    }

    let trash_guide_signals = trash_guides::detect_token_signals(&normalized_tokens);
    enrichment.is_ai_enhanced |= trash_guide_signals.ai_enhanced;
    enrichment.is_proper_upload |= trash_guide_signals.proper;
    enrichment.is_repack |= trash_guide_signals.repack;
    // Keep legacy anime-version and inclusive flag semantics at revision one.
    enrichment.revision = enrichment.revision.max(i32::from(
        enrichment.is_proper_upload || enrichment.is_repack,
    ));
    enrichment.is_hardcoded_subs |= trash_guide_signals.hardcoded_subs;

    enrichment.languages_audio = dedupe_keep_order(enrichment.languages_audio);
    // fork (P27b): the German DL/ML rule of both arrs: DL carries the original
    // track (except `WEB-DL`), ML the original plus English.
    if enrichment.languages_audio == ["deu"] {
        for (i, (_, token)) in scoped_tokens.iter().enumerate() {
            let previous = i.checked_sub(1).map(|p| scoped_tokens[p].1.normalized.as_str());
            match token.normalized.as_str() {
                "DL" if previous != Some("WEB") => enrichment.is_original_audio = true,
                "ML" => {
                    enrichment.is_original_audio = true;
                    push_unique(&mut enrichment.languages_audio, "eng");
                }
                _ => {}
            }
        }
    }
    enrichment.languages_subtitles = dedupe_keep_order(enrichment.languages_subtitles);
    enrichment.audio_codecs = dedupe_keep_order(enrichment.audio_codecs);

    if enrichment.is_dual_audio || enrichment.languages_audio.len() > 1 {
        enrichment.is_dubs_only = false;
    } else if trash_guide_signals.dubs_only {
        enrichment.is_dubs_only = true;
    }

    enrichment.normalized_source = normalize_source_for_service(
        candidate
            .projected
            .source
            .as_ref()
            .map(ReleaseSource::as_str),
        candidate
            .projected
            .streaming_service
            .as_ref()
            .map(crate::model::StreamingService::as_str),
    );
    if enrichment.normalized_source.is_some() {
        enrichment
            .parse_hints
            .push("normalize:service_webrip_to_webdl".to_string());
    }

    // fork (P24): HD DVD is the Bluray family (arr SourceRegex); disc images
    // (RawDiskSpecification + Radarr BRDISKRegex) are flagged as discs.
    let src = candidate.projected.source;
    let hd_dvd = is_hd_dvd(tokens) && matches!(src, None | Some(ReleaseSource::Dvd));
    if hd_dvd {
        enrichment
            .normalized_source
            .get_or_insert_with(|| "BluRay".into());
    }
    let effective = if hd_dvd {
        Some(ReleaseSource::BluRay)
    } else {
        src
    };
    if let Some(family) = disc_image(tokens, effective) {
        enrichment.is_bd_disk = true;
        if effective.is_none() {
            enrichment
                .normalized_source
                .get_or_insert_with(|| family.as_str().into());
        }
    }

    enrichment
}

pub(crate) fn project_final_metadata(
    mut projected: ParsedReleaseMetadata,
    enrichment: &MetadataEnrichment,
) -> ParsedReleaseMetadata {
    projected.languages_audio = enrichment.languages_audio.clone();
    projected.languages_subtitles = enrichment.languages_subtitles.clone();

    for external_id in &enrichment.external_ids {
        if !projected.external_ids.iter().any(|existing| {
            existing.source == external_id.source
                && existing.value.eq_ignore_ascii_case(&external_id.value)
        }) {
            projected.external_ids.push(external_id.clone());
        }
    }

    if projected.tmdb_id.is_none() {
        projected.tmdb_id = enrichment.tmdb_id.clone();
    }

    if projected.video_encoding.is_none() {
        projected.video_encoding = enrichment.video_encoding.clone();
    }
    if projected.video_codec.is_none() {
        projected.video_codec = enrichment
            .video_codec
            .as_deref()
            .and_then(VideoCodec::parse);
    }
    if enrichment.audio.is_some() {
        projected.audio = enrichment.audio.as_deref().and_then(AudioCodec::parse);
    }
    if !enrichment.audio_codecs.is_empty() {
        projected.audio_codecs = enrichment
            .audio_codecs
            .iter()
            .filter_map(|codec| AudioCodec::parse(codec))
            .collect();
    } else if let Some(audio) = projected.audio {
        projected.audio_codecs = vec![audio];
    }
    if enrichment.audio_channels.is_some() {
        projected.audio_channels = enrichment.audio_channels.clone();
    }

    projected.stereoscopy = enrichment.stereoscopy;
    projected.is_dual_audio = enrichment.is_dual_audio;
    projected.is_multi_audio = enrichment.is_multi_audio;
    projected.is_original_audio = enrichment.is_original_audio; // fork (P27b)
    projected.is_atmos = enrichment.is_atmos;
    projected.is_dolby_vision = enrichment.is_dolby_vision;
    projected.detected_hdr = enrichment.detected_hdr;
    projected.has_hdr_fallback = enrichment.has_hdr_fallback;
    projected.is_hdr10plus = enrichment.is_hdr10plus;
    projected.is_hlg = enrichment.is_hlg;
    projected.is_10bit = enrichment.is_10bit;
    projected.fps = enrichment.fps;
    projected.is_proper_upload = enrichment.is_proper_upload;
    projected.is_repack = enrichment.is_repack;
    projected.revision = enrichment.revision;
    projected.is_bd_disk = enrichment.is_bd_disk;
    projected.is_ai_enhanced = enrichment.is_ai_enhanced;
    projected.is_hardcoded_subs = enrichment.is_hardcoded_subs;
    projected.is_uncensored = enrichment.is_uncensored;
    projected.is_dubs_only = enrichment.is_dubs_only;
    if enrichment.anime_version.is_some() {
        projected.anime_version = enrichment.anime_version;
    }

    if projected.is_remux
        && projected
            .edition
            .as_deref()
            .is_some_and(|value| value.eq_ignore_ascii_case("remux"))
    {
        projected.edition = None;
    }
    if projected.is_repack
        && projected
            .edition
            .as_deref()
            .is_some_and(|value| value.eq_ignore_ascii_case("repack"))
    {
        projected.edition = None;
    }
    if projected.is_uncensored
        && projected
            .edition
            .as_deref()
            .is_some_and(|value| value.eq_ignore_ascii_case("uncensored"))
    {
        projected.edition = None;
    }
    if enrichment.edition.is_some() {
        projected.edition = enrichment.edition.clone();
    }

    if let Some(normalized_source) = enrichment.normalized_source.clone() {
        projected.source = ReleaseSource::parse(&normalized_source);
    }

    for hint in &enrichment.parse_hints {
        if !projected
            .parse_hints
            .iter()
            .any(|existing| existing == hint)
        {
            projected.parse_hints.push(hint.clone());
        }
    }

    projected.missing_fields = collect_missing_fields(&projected);
    projected
}

pub(crate) fn collect_missing_fields(projected: &ParsedReleaseMetadata) -> Vec<String> {
    let mut missing_fields = Vec::new();
    if projected.quality.is_none() {
        missing_fields.push("quality".to_string());
    }
    if projected.source.is_none() {
        missing_fields.push("source".to_string());
    }
    if projected.video_codec.is_none() {
        missing_fields.push("video_codec".to_string());
    }
    if projected.audio.is_none() {
        missing_fields.push("audio".to_string());
    }
    if projected.year.is_none() {
        missing_fields.push("year".to_string());
    }
    missing_fields
}

fn metadata_tokens_for_candidate<'a>(
    tokens: &'a [Token],
    candidate: &ReleaseParseCandidate,
) -> Vec<(usize, &'a Token)> {
    let first_title_token = candidate
        .zones
        .title_zones
        .iter()
        .map(|range| range.start_token)
        .min()
        .unwrap_or(0);
    let metadata_start = candidate
        .zones
        .metadata_zone
        .map(|range| range.start_token)
        .unwrap_or(tokens.len());
    let mut scoped_indices = Vec::new();
    scoped_indices.extend((0..first_title_token).filter(|index| {
        !metadata_token_is_protected(candidate, *index)
            && tokens
                .get(*index)
                .is_some_and(|token| is_prefix_metadata_token(token.normalized.as_str()))
    }));
    scoped_indices.extend((0..metadata_start).filter(|index| {
        !metadata_token_is_protected(candidate, *index)
            && tokens
                .get(*index)
                .is_some_and(|token| is_gap_metadata_token(token.normalized.as_str()))
    }));

    scoped_indices.extend(p39_readable_outside_metadata(tokens, candidate));

    let Some(metadata_zone) = candidate.zones.metadata_zone else {
        scoped_indices.sort_unstable();
        scoped_indices.dedup();
        return scoped_indices
            .into_iter()
            .filter_map(|index| tokens.get(index).map(|token| (index, token)))
            .collect();
    };
    scoped_indices.extend(
        (metadata_zone.start_token..metadata_zone.end_token)
            .filter(|index| !metadata_token_is_protected(candidate, *index)),
    );
    scoped_indices.sort_unstable();
    scoped_indices.dedup();
    scoped_indices
        .into_iter()
        .filter_map(|index| tokens.get(index).map(|token| (index, token)))
        .collect()
}

/// fork (P39): `by Videomann`, a trailing `+ Original` or `SxxEyy Original`, and a run
/// of language atoms that reaches into the release-group span (`HIN-ENG-GER`,
/// `LT.LV.RU`, `Louige-CZ.EN`, `DTS[EN+ES]`, `WEBRip-AVC Ukr/Eng`) are language evidence, not a group.
/// The group value itself is unchanged.
fn p39_readable_outside_metadata(tokens: &[Token], candidate: &ReleaseParseCandidate) -> Vec<usize> {
    let in_title = |i: usize| token_in_ranges(i, candidate.zones.title_zones.as_slice());
    let in_group = |i: usize| token_in_ranges(i, candidate.zones.release_group_span.as_slice());
    let atom = |i: usize| {
        let t = &tokens[i];
        let (names, raws): (Vec<_>, Vec<_>) = (t.normalized.split('+').collect(), t.raw.split('+').collect());
        names.len() == raws.len()
            && names
                .iter()
                .zip(&raws)
                .all(|(a, r)| parse_language_hint(a).is_some() && language_token_case_ok(a, r))
    };
    let mut out = Vec::new();
    for i in (0..tokens.len()).filter(|&i| !in_title(i)) {
        let t = tok(tokens, i);
        let previous = i.checked_sub(1).map_or("", |p| tok(tokens, p));
        let episode_marker = previous.strip_prefix('S').is_some_and(|rest| {
            rest.starts_with(|c: char| c.is_ascii_digit())
                && rest.contains('E')
                && rest.chars().all(|c| c.is_ascii_digit() || c == 'E')
        });
        if t == "VIDEOMANN" || (matches!(t, "ORIGINAL" | "ORIG") && (previous == "+" || episode_marker)) {
            out.push(i);
        }
    }
    let mut i = 0;
    while i < tokens.len() {
        if in_title(i) || !atom(i) {
            i += 1;
            continue;
        }
        let start = i;
        let linked = |i: usize| {
            joined(tokens, i)
                || (tokens[i + 1].separator_before == SeparatorKind::Slash
                    && tokens[i + 1].span.start.checked_sub(tokens[i].span.end) == Some(1))
        };
        while i + 1 < tokens.len() && !in_title(i + 1) && atom(i + 1) && linked(i) {
            i += 1;
        }
        let run = start..=i;
        let single_list = start == i && tokens[i].normalized.contains('+');
        // no metadata zone at all (`Title / Alias (2022) WEBRip-AVC Ukr/Eng`): a run still counts
        if (start < i || single_list) && (candidate.zones.metadata_zone.is_none() || run.clone().any(in_group)) {
            out.extend(run);
        }
        i += 1;
    }
    out
}

/// fork (P39): the language named by the tail after the last comma of a token
/// (`0,Ing` -> `ING`) with a leading `2x` multiplier removed, when it differs
/// from the token and reads as a language.
fn glued_language_atom(token: &Token) -> Option<String> {
    let raw = token.raw.rsplit(',').next()?;
    let atom = strip_language_multiplier(&crate::lex::normalize_token(raw)).to_string();
    (atom != token.normalized
        && parse_language_hint(&atom).is_some()
        && language_token_case_ok(&atom, raw.trim_start_matches(|c: char| c.is_ascii_digit() || c == 'x' || c == 'X')))
    .then_some(atom)
}

fn metadata_token_is_protected(candidate: &ReleaseParseCandidate, index: usize) -> bool {
    token_in_ranges(index, candidate.zones.title_zones.as_slice())
        || token_in_ranges(index, candidate.zones.release_group_span.as_slice())
        || candidate.context_title_matches.iter().any(|match_| {
            index >= match_.token_range.start_token && index < match_.token_range.end_token
        })
}

fn is_prefix_metadata_token(token: &str) -> bool {
    matches!(
        token,
        "BDISO" | "BDMV" | "BD25" | "BD50" | "BD66" | "BD100" | "BRDISK"
    )
}

/// fork (P24): the arr `[-_. ]`: exactly one separator character between
/// token `i` and the next one.
pub(crate) fn joined(tokens: &[Token], i: usize) -> bool {
    tokens.get(i + 1).is_some_and(|next| {
        next.span.start.checked_sub(tokens[i].span.end) == Some(1)
            && matches!(
                next.separator_before,
                SeparatorKind::Dot
                    | SeparatorKind::Underscore
                    | SeparatorKind::Space
                    | SeparatorKind::Hyphen
            )
    })
}

pub(crate) fn tok(tokens: &[Token], i: usize) -> &str {
    tokens.get(i).map_or("", |token| token.normalized.as_str())
}

/// `Blu[-_. ]?ray` starting at `i`: the index of its last token.
fn bluray_word(tokens: &[Token], i: usize) -> Option<usize> {
    match tok(tokens, i) {
        "BLURAY" => Some(i),
        "BLU" if joined(tokens, i) && tok(tokens, i + 1) == "RAY" => Some(i + 1),
        _ => None,
    }
}

fn hd_dvd_at(tokens: &[Token], i: usize) -> bool {
    matches!(tok(tokens, i), "HDDVD" | "HDDVDRIP")
        || (tok(tokens, i) == "HD"
            && joined(tokens, i)
            && matches!(tok(tokens, i + 1), "DVD" | "DVDRIP"))
}

fn is_hd_dvd(tokens: &[Token]) -> bool {
    (0..tokens.len()).any(|i| hd_dvd_at(tokens, i))
}

/// `\d?x?M?DVD` with an optional `R`, `5` or `9` tail (RawDisk); `rest`
/// is what follows `DVD`.
fn dvd_disc_stem(token: &str) -> Option<&str> {
    let t = token
        .strip_prefix(|c: char| c.is_ascii_digit())
        .unwrap_or(token);
    let t = t.strip_prefix('X').unwrap_or(t);
    let t = t.strip_prefix('M').unwrap_or(t);
    t.strip_prefix("DVD")
}

fn disc_codec_at(tokens: &[Token], i: usize) -> bool {
    match tok(tokens, i) {
        "AVC" | "HEVC" | "VC1" | "MVC" | "MPEG2" | "BDMV" | "ISO" => true,
        "VC" => joined(tokens, i) && tok(tokens, i + 1) == "1",
        "MPEG" => joined(tokens, i) && tok(tokens, i + 1) == "2",
        _ => false,
    }
}

/// fork (P24): the disc family of a disc-image release name, or `None`.
/// Unguarded shapes follow RawDiskSpecification (both arrs) and our fused
/// tokens; guarded shapes follow Radarr `BRDISKRegex` and only apply to a
/// Bluray-family or unknown source.
fn disc_image(tokens: &[Token], src: Option<ReleaseSource>) -> Option<ReleaseSource> {
    let n = tokens.len();
    let all_digits =
        |i: usize| !tok(tokens, i).is_empty() && tok(tokens, i).bytes().all(|c| c.is_ascii_digit());
    let disc_size = |t: &str| matches!(t, "25" | "50" | "66" | "100" | "ISO");
    for i in 0..n {
        let t = tok(tokens, i);
        if matches!(t, "BDMV" | "BRDISK")
            || ["BD", "UHD"]
                .iter()
                .any(|prefix| t.strip_prefix(prefix).is_some_and(disc_size))
        {
            return Some(ReleaseSource::BrDisk);
        }
        if t == "COMPLETE"
            && joined(tokens, i)
            && (bluray_word(tokens, i + 1).is_some()
                || (tok(tokens, i + 1) == "UHD"
                    && joined(tokens, i + 1)
                    && bluray_word(tokens, i + 2).is_some()))
        {
            return Some(ReleaseSource::BrDisk);
        }
        if matches!(t, "DISC" | "DISK")
            && joined(tokens, i)
            && all_digits(i + 1)
            && joined(tokens, i + 1)
        {
            let mut next = i + 2;
            if matches!(
                tok(tokens, next),
                "480P" | "480I" | "720P" | "720I" | "1080P" | "1080I" | "2160P" | "2160I"
            ) && joined(tokens, next)
            {
                next += 1;
            }
            if bluray_word(tokens, next).is_some() {
                return Some(ReleaseSource::BrDisk);
            }
        }
        if t == "FULL" && joined(tokens, i) && bluray_word(tokens, i + 1).is_some() {
            return Some(ReleaseSource::BrDisk);
        }
        match dvd_disc_stem(t) {
            Some("R" | "5" | "9") => return Some(ReleaseSource::Dvd),
            Some("")
                if joined(tokens, i)
                    && tokens[i + 1].separator_before == SeparatorKind::Hyphen
                    && matches!(tok(tokens, i + 1), "R" | "5" | "9") =>
            {
                return Some(ReleaseSource::Dvd);
            }
            _ => {}
        }
    }

    if !matches!(
        src,
        None | Some(ReleaseSource::BluRay) | Some(ReleaseSource::BrDisk)
    ) {
        return None;
    }
    let german = (0..n).find(|&i| tok(tokens, i).starts_with("GERMAN"));
    let excluded = (0..n).any(|i| {
        let t = tok(tokens, i);
        (t == "DVD" && !(i > 0 && tok(tokens, i - 1) == "HD" && joined(tokens, i - 1)))
            || matches!(
                t,
                "BDRIP" | "720P" | "MKV" | "XVID" | "WMV" | "D3G" | "REMUX" | "BDREMUX"
            )
            || matches!(t, "X264" | "H264" | "X265" | "H265")
            || (matches!(t, "X" | "H")
                && joined(tokens, i)
                && matches!(tok(tokens, i + 1), "264" | "265"))
    }) || ((0..n).any(|i| tok(tokens, i) == "1080P")
        && (0..n).any(|i| tok(tokens, i).contains("HEVC")))
        || german.is_some_and(|g| {
            (g + 1..n).any(|i| {
                let t = tok(tokens, i);
                t.ends_with("DL") || t.ends_with("ML")
            }) || ((0..g).any(|i| all_digits(i) && tok(tokens, i).len() == 4)
                && (g + 1..n).any(|i| disc_codec_at(tokens, i)))
        });
    if excluded {
        return None;
    }
    let bluray_family = |i: usize| {
        bluray_word(tokens, i).is_some() || tok(tokens, i) == "BD" || hd_dvd_at(tokens, i)
    };
    let shape_a = (0..n).any(bluray_family) && (0..n).any(|i| disc_codec_at(tokens, i));
    let shape_b = (0..n).any(|i| matches!(tok(tokens, i), "COMPLETE" | "DISC" | "DISK"))
        && (0..n).any(|i| bluray_word(tokens, i).is_some() || hd_dvd_at(tokens, i));
    let shape_c = (0..n).any(|i| {
        let t = tok(tokens, i);
        (matches!(t, "BD" | "UHD") && joined(tokens, i) && disc_size(tok(tokens, i + 1)))
            || (t == "3D" && joined(tokens, i) && tok(tokens, i + 1) == "BD")
            || t == "3DBD"
            || (t == "BR" && joined(tokens, i) && tok(tokens, i + 1) == "DISK")
    });
    (shape_a || shape_b || shape_c).then_some(ReleaseSource::BrDisk)
}

fn is_gap_metadata_token(token: &str) -> bool {
    is_prefix_metadata_token(token)
        || matches!(
            token,
            "DUB"
                | "DUBBED"
                | "DUBS"
                | "DUAL"
                | "DUALAUDIO"
                | "ENGLISH"
                | "MULTI"
                | "MULTIAUDIO"
                | "MULTISUB"
                | "MULTISUBS"
                | "SUB"
                | "SUBS"
        )
}

fn token_in_ranges(index: usize, ranges: &[crate::model::TokenRange]) -> bool {
    ranges
        .iter()
        .any(|range| index >= range.start_token && index < range.end_token)
}

fn parse_tmdb_id_from_tokens(tokens: &[String]) -> Option<u32> {
    for (index, token) in tokens.iter().enumerate() {
        if let Some(rest) = token.strip_prefix("TMDBID") {
            let digits = rest.trim_start_matches(['-', '_']);
            if !digits.is_empty() && digits.chars().all(|character| character.is_ascii_digit()) {
                return digits.parse::<u32>().ok();
            }
        }
        if let Some(rest) = token.strip_prefix("TMDB") {
            let digits = rest.trim_start_matches(['-', '_']);
            if !digits.is_empty() && digits.chars().all(|character| character.is_ascii_digit()) {
                return digits.parse::<u32>().ok();
            }
        }
        if matches!(token.as_str(), "TMDB" | "TMDBID")
            && let Some(next) = tokens.get(index + 1)
            && next.chars().all(|character| character.is_ascii_digit())
        {
            return next.parse::<u32>().ok();
        }
    }
    None
}

fn push_unique(values: &mut Vec<String>, value: &str) {
    if !values
        .iter()
        .any(|existing| existing.eq_ignore_ascii_case(value))
    {
        values.push(value.to_string());
    }
}

fn dedupe_keep_order(values: Vec<String>) -> Vec<String> {
    let mut output = Vec::new();
    for value in values {
        if !output
            .iter()
            .any(|existing: &String| existing.eq_ignore_ascii_case(&value))
        {
            output.push(value);
        }
    }
    output
}

/// fork (P27d): arr's CaseSensitiveLanguageRegex. These short codes are ordinary
/// words when written in lower or mixed case (`En`, `iT`), so only the
/// all-upper-case spelling names a language.
/// fork (P27e): `2XUKR` is two Ukrainian tracks.
fn strip_language_multiplier(atom: &str) -> &str {
    let rest = atom.trim_start_matches(|c: char| c.is_ascii_digit());
    if rest.len() == atom.len() {
        return atom;
    }
    rest.strip_prefix('X').unwrap_or(rest)
}

fn language_token_case_ok(token: &str, raw: &str) -> bool {
    !matches!(token, "EN" | "ES" | "DE" | "CZ" | "SK" | "LT" | "PL" | "BG")
        || !raw.chars().any(char::is_lowercase)
}

fn normalize_language_token(token: &str) -> Option<&'static str> {
    match token {
        "EN" | "ENG" | "ENGLISH" | "EN-GB" => Some("eng"),
        "JA" | "JP" | "JPN" | "JAP" | "JAPANESE" => Some("jpn"),
        "FR" | "FRA" | "FRE" | "FRENCH" | "TRUEFRENCH" | "VF" | "VF2" | "VFF" | "VFQ" | "VFI" => {
            Some("fra")
        }
        "DE" | "DEU" | "GER" | "GERMAN" | "SWISSGERMAN" => Some("deu"),
        "ES" | "SPA" | "ESP" | "SPANISH" | "ESPANOL" | "CASTELLANO" => Some("spa"),
        // fork (P27d): bare IT is not read, as in the arrs
        "ITA" | "ITALIAN" => Some("ita"),
        "RU" | "RUS" | "RUSSIAN" => Some("rus"),
        // Bare `UK` is the United Kingdom in release names (`UK.BluRay`), so
        // only the three-letter code and the full name name Ukrainian.
        "UKR" | "UKRAINIAN" => Some("ukr"),
        "PT" | "POR" | "PORTUGUESE" => Some("por"),
        "PTBR" | "POR-BR" | "PT-BR" | "BRAZILIAN" | "DUBLADO" => Some("por"),
        "LATINO" | "LAT" => Some("spa"),
        "PL" | "POL" | "POLISH" | "PLLEK" | "LEKPL" | "PLDUB" | "DUBPL" => Some("pol"),
        "FI" | "FIN" | "FINNISH" => Some("fin"),
        "HU" | "HUN" | "HUNGARIAN" => Some("hun"),
        "HE" | "HEB" | "HEBREW" => Some("heb"),
        "ZH" | "ZHO" | "CHI" | "CHINESE" | "CHS" | "CHT" | "BIG5" | "GB" => Some("zho"),
        "KO" | "KOR" | "KOREAN" | "KORSUB" | "KORSUBS" => Some("kor"),
        "RO" | "RON" | "RUM" | "ROMANIAN" | "RODUBBED" => Some("ron"),
        "SV" | "SWE" | "SWEDISH" => Some("swe"),
        "NOR" | "NORWEGIAN" => Some("nor"),
        "DA" | "DAN" | "DANISH" => Some("dan"),
        "NL" | "NLD" | "DUTCH" => Some("nld"),
        "CS" | "CES" | "CZECH" => Some("ces"),
        "TR" | "TUR" | "TURKISH" => Some("tur"),
        "BG" | "BUL" | "BULGARIAN" | "BGAUDIO" => Some("bul"),
        "HI" | "HIN" | "HINDI" => Some("hin"),
        "TH" | "THA" | "THAI" => Some("tha"),
        "AR" | "ARA" => Some("ara"),
        "IS" | "ISL" | "ICELANDIC" => Some("isl"),
        "LV" | "LAV" | "LATVIAN" => Some("lav"),
        "LT" | "LIT" | "LITHUANIAN" => Some("lit"),
        "VI" | "VIE" | "VIETNAMESE" => Some("vie"),
        "CA" | "CAT" | "CATALAN" => Some("cat"),
        "KA" | "KAT" | "GEORGIAN" => Some("kat"),
        // fork (P27d): arr case-sensitive short codes
        "CZ" => Some("ces"),
        "SK" => Some("slk"),
        // fork (P27f): vocabulary the arrs read
        "GREEK" => Some("ell"),
        "ARABIC" => Some("ara"),
        "PERSIAN" | "FARSI" => Some("fas"),
        "BENGALI" => Some("ben"),
        "TEL" | "TELUGU" => Some("tel"),
        "TAMIL" => Some("tam"),
        "SLOVAK" => Some("slk"),
        "FLEMISH" => Some("nld"),
        "CATALA" => Some("cat"),
        "MALAYALAM" => Some("mal"),
        "KANNADA" => Some("kan"),
        "ALBANIAN" => Some("sqi"),
        "AFRIKAANS" => Some("afr"),
        "MARATHI" => Some("mar"),
        "TAGALOG" => Some("tgl"),
        "URDU" => Some("urd"),
        "ROMANSH" | "RUMANTSCH" | "ROMANSCH" => Some("roh"),
        "MONGOLIAN" | "KHALKHA" => Some("mon"),
        "CANTONESE" | "MANDARIN" => Some("zho"),
        "VIDEOMANN" => Some("deu"),
        "GEO" => Some("kat"),
        "ING" => Some("eng"),
        _ => None,
    }
}

fn parse_language_token_with_affixes(token: &str) -> Option<&'static str> {
    if let Some(language) = normalize_language_token(token) {
        return Some(language);
    }
    const AFFIXES: &[&str] = &[
        "DUB",
        "DUBBED",
        "DUBS",
        "SUB",
        "SUBS",
        "SUBBED",
        "SUBTITLE",
        "SUBTITLES",
        "AUDIO",
        "CC",
        "FORCED",
    ];
    for affix in AFFIXES {
        if token.starts_with(affix) && token.len() > affix.len() {
            let tail = &token[affix.len()..];
            if let Some(language) = normalize_language_token(tail) {
                return Some(language);
            }
        }
        if token.ends_with(affix) && token.len() > affix.len() {
            let head = &token[..token.len() - affix.len()];
            if let Some(language) = normalize_language_token(head) {
                return Some(language);
            }
        }
    }
    None
}

fn parse_language_hint(token: &str) -> Option<&'static str> {
    if token == "VOSTFR" {
        return Some("fra");
    }
    if token.ends_with("SUB") || token.ends_with("SUBS") || token.contains("VOST") {
        return None;
    }
    parse_language_token_with_affixes(token).or_else(|| normalize_language_token(token))
}

fn has_language_context_token(token: &str) -> Option<LanguageScope> {
    if token.starts_with("SUB") || token.starts_with("VOST") || token.contains("SUBS") {
        return Some(LanguageScope::Subtitle);
    }
    if LANG_AUDIO_MARKERS.contains(&token) {
        Some(LanguageScope::Audio)
    } else if LANG_SUBTITLE_MARKERS.contains(&token) || token.starts_with("MULTI") {
        Some(LanguageScope::Subtitle)
    } else {
        None
    }
}

fn parse_video(token: &str) -> (Option<String>, Option<String>) {
    let video_encoding = if token.contains("X264") {
        Some("x264".to_string())
    } else if token.contains("X265") {
        Some("x265".to_string())
    } else {
        None
    };
    let codec = if token.contains("H266") || token.contains("VVC") {
        Some("VVC".to_string())
    } else if token.contains("H265") || token.contains("HEVC") || token == "X265" {
        Some("H.265".to_string())
    } else if token.contains("H264") || token.contains("AVC") || token == "X264" {
        Some("H.264".to_string())
    } else if token == "AV1" {
        Some("AV1".to_string())
    } else if token == "VP9" {
        Some("VP9".to_string())
    } else if token == "VC1" {
        Some("VC1".to_string())
    } else if token == "MPEG2" {
        Some("MPEG-2".to_string())
    } else if token == "XVID" {
        Some("XVID".to_string())
    } else if token == "DIVX" {
        Some("DIVX".to_string())
    } else {
        None
    };
    (codec, video_encoding)
}

fn is_10bit_token(token: &str) -> bool {
    matches!(token, "10BIT" | "10BITS" | "HI10" | "HI10P")
        || token.ends_with("10BIT")
        || token.ends_with("10BITS")
}

pub(crate) fn parse_split_video_codec(token: &str, next: Option<&str>) -> Option<&'static str> {
    match (token, next) {
        ("H" | "X", Some("265")) => Some("H.265"),
        ("H" | "X", Some("264")) => Some("H.264"),
        ("H", Some("266")) => Some("VVC"),
        ("VC", Some("1")) => Some("VC1"),
        ("MPEG", Some("2")) => Some("MPEG-2"),
        _ => None,
    }
}

fn parse_split_video_encoding(token: &str, next: Option<&str>) -> Option<&'static str> {
    match (token, next) {
        ("X", Some("265")) => Some("x265"),
        ("X", Some("264")) => Some("x264"),
        _ => None,
    }
}

fn parse_channels(value: &str) -> Option<String> {
    let upper = value.to_ascii_uppercase();
    if matches!(upper.as_str(), "20" | "51" | "71") {
        return match upper.as_str() {
            "20" => Some("2.0".to_string()),
            "51" => Some("5.1".to_string()),
            "71" => Some("7.1".to_string()),
            _ => None,
        };
    }
    if (upper.ends_with("CH") || upper.ends_with("CHS"))
        && !upper.ends_with("ARCH")
        && !upper.ends_with("CHIP")
    {
        let trimmed = upper.trim_end_matches("CHS").trim_end_matches("CH");
        if is_digit_str(trimmed) && !trimmed.is_empty() {
            return Some(format!("{trimmed}.0"));
        }
    }
    if upper.ends_with("CHANNELS") {
        let trimmed = upper.trim_end_matches("CHANNELS");
        if is_digit_str(trimmed) && !trimmed.is_empty() {
            return Some(format!("{trimmed}.0"));
        }
    }
    let segments = upper.split('.').collect::<Vec<_>>();
    if segments.len() >= 2
        && segments.iter().take(2).all(|segment| {
            !segment.is_empty()
                && segment.len() <= 2
                && segment.bytes().all(|byte| byte.is_ascii_digit())
        })
    {
        return Some(format!("{}.{}", segments[0], segments[1]));
    }
    None
}

fn record_audio(enrichment: &mut MetadataEnrichment, audio: &ParsedAudio) {
    if enrichment.audio.is_none() {
        enrichment.audio = Some(audio.codec.to_string());
    }
    push_unique(&mut enrichment.audio_codecs, audio.codec);
    if enrichment.audio_channels.is_none() {
        enrichment.audio_channels = audio.channels.clone();
    }
}

fn fill_following_audio_channels(
    enrichment: &mut MetadataEnrichment,
    tokens: &[String],
    index: usize,
    codec: &str,
) {
    if enrichment.audio_channels.is_some()
        || !matches!(
            codec,
            "DDP"
                | "DD"
                | "AAC"
                | "AC3"
                | "DTS"
                | "DTSHD"
                | "DTSMA"
                | "DTSX"
                | "TRUEHD"
                | "EAC3"
                | "PCM"
                | "OPUS"
                | "VORBIS"
                | "MP3"
        )
    {
        return;
    }

    for offset in 1..=3 {
        let Some(candidate_token) = tokens.get(index + offset) else {
            break;
        };
        if let Some(channels) = parse_channels(candidate_token) {
            enrichment.audio_channels = Some(channels);
            break;
        }
        if let Some(left) = tokens.get(index + offset)
            && let Some(right) = tokens.get(index + offset + 1)
            && is_digit_str(left)
            && is_digit_str(right)
        {
            enrichment.audio_channels = Some(format!("{left}.{right}"));
            break;
        }
    }
}

fn parse_split_audio_at(tokens: &[String], index: usize) -> Option<(ParsedAudio, usize)> {
    let token = tokens.get(index)?.as_str();
    let next = tokens.get(index + 1).map(String::as_str);
    let third = tokens.get(index + 2).map(String::as_str);

    if token == "DTS" && next == Some("HD") {
        let (codec, channel_start, base_consumed) = if third == Some("MA") {
            ("DTSMA", index + 3, 3)
        } else if third.is_some_and(|value| value.starts_with("MA")) {
            ("DTSMA", index + 2, 3)
        } else {
            ("DTSHD", index + 2, 2)
        };
        let (channels, channel_consumed) = parse_channels_from_tokens(tokens, channel_start);
        return Some((
            ParsedAudio { codec, channels },
            base_consumed + channel_consumed,
        ));
    }

    if token == "DTS" && next == Some("X") {
        let (channels, channel_consumed) = parse_channels_from_tokens(tokens, index + 2);
        return Some((
            ParsedAudio {
                codec: "DTSX",
                channels,
            },
            2 + channel_consumed,
        ));
    }

    if token == "DTS" && next.is_some_and(|value| value.starts_with("HD")) {
        let (channels, channel_consumed) = parse_channels_from_tokens(tokens, index + 1);
        return Some((
            ParsedAudio {
                codec: "DTSHD",
                channels,
            },
            2 + channel_consumed.saturating_sub(1),
        ));
    }

    if token == "AC" && next == Some("3") {
        return Some((
            ParsedAudio {
                codec: "AC3",
                channels: None,
            },
            2,
        ));
    }

    if token == "E" && next == Some("AC") && third == Some("3") {
        let (channels, channel_consumed) = parse_channels_from_tokens(tokens, index + 3);
        return Some((
            ParsedAudio {
                codec: "EAC3",
                channels,
            },
            3 + channel_consumed,
        ));
    }

    if (token == "EAC" || token == "EC") && next == Some("3") {
        let (channels, channel_consumed) = parse_channels_from_tokens(tokens, index + 2);
        return Some((
            ParsedAudio {
                codec: "EAC3",
                channels,
            },
            2 + channel_consumed,
        ));
    }

    None
}

fn parse_channels_from_tokens(tokens: &[String], index: usize) -> (Option<String>, usize) {
    let Some(token) = tokens.get(index) else {
        return (None, 0);
    };
    if let Some(channels) = parse_channels(token) {
        return (Some(channels), 1);
    }
    if let Some(left) = tokens.get(index)
        && let Some(right) = tokens.get(index + 1)
        && is_digit_str(left)
        && is_digit_str(right)
    {
        return (Some(format!("{left}.{right}")), 2);
    }
    (None, 0)
}

fn parse_audio(raw_token: &str, next: Option<&str>) -> Option<ParsedAudio> {
    let token = raw_token.trim().trim_start_matches('+');
    if token.is_empty() {
        return None;
    }
    if token.starts_with("DDP") || token.starts_with("DD+") {
        let suffix = token.trim_start_matches("DDP").trim_start_matches("DD+");
        return Some(ParsedAudio {
            codec: "DDP",
            channels: parse_channels(suffix)
                .or_else(|| parse_channels(token))
                .or_else(|| channel_pair_from_suffix(suffix, next))
                .or_else(|| next.and_then(parse_channels)),
        });
    }
    if token.starts_with("AC3") || token.starts_with("AC-3") {
        let suffix = token.trim_start_matches("AC-3").trim_start_matches("AC3");
        return Some(ParsedAudio {
            codec: "AC3",
            channels: parse_channels(suffix)
                .or_else(|| parse_channels(token))
                .or_else(|| next.and_then(parse_channels)),
        });
    }
    if token.starts_with("DD") {
        let suffix = token.trim_start_matches("DD");
        let channels = parse_channels(suffix).or_else(|| next.and_then(parse_channels));
        if token == "DD" || !suffix.is_empty() || channels.is_some() {
            return Some(ParsedAudio {
                codec: "DD",
                channels: channels.or_else(|| channel_pair_from_suffix(suffix, next)),
            });
        }
    }
    if token.starts_with("EAC3") || token.starts_with("EC3") || token.starts_with("E-AC-3") {
        return Some(ParsedAudio {
            codec: "EAC3",
            channels: parse_channels(token).or_else(|| next.and_then(parse_channels)),
        });
    }
    if token.starts_with("DTS-X") || token.starts_with("DTSX") {
        return Some(ParsedAudio {
            codec: "DTSX",
            channels: parse_channels(token).or_else(|| next.and_then(parse_channels)),
        });
    }
    if token.starts_with("DTS-MA") || token.starts_with("DTSMA") {
        return Some(ParsedAudio {
            codec: "DTSMA",
            channels: parse_channels(token).or_else(|| next.and_then(parse_channels)),
        });
    }
    if token.starts_with("DTS-HD") || token.starts_with("DTSHD") {
        return Some(ParsedAudio {
            codec: "DTSHD",
            channels: parse_channels(token).or_else(|| next.and_then(parse_channels)),
        });
    }
    if token.starts_with("DTS") {
        return Some(ParsedAudio {
            codec: "DTS",
            channels: parse_channels(token).or_else(|| next.and_then(parse_channels)),
        });
    }
    if token.starts_with("TRUEHD") {
        return Some(ParsedAudio {
            codec: "TRUEHD",
            channels: parse_channels(token).or_else(|| next.and_then(parse_channels)),
        });
    }
    if token.starts_with("FLAC") {
        return Some(ParsedAudio {
            codec: "FLAC",
            channels: None,
        });
    }
    if token.starts_with("OPUS") {
        return Some(ParsedAudio {
            codec: "OPUS",
            channels: parse_channels(token).or_else(|| next.and_then(parse_channels)),
        });
    }
    if token.starts_with("AAC") {
        return Some(ParsedAudio {
            codec: "AAC",
            channels: parse_channels(token)
                .or_else(|| channel_pair_from_codec_prefix("AAC", token, next))
                .or_else(|| next.and_then(parse_channels)),
        });
    }
    if token.starts_with("MP3") {
        return Some(ParsedAudio {
            codec: "MP3",
            channels: parse_channels(token).or_else(|| next.and_then(parse_channels)),
        });
    }
    if token.starts_with("VORBIS") {
        return Some(ParsedAudio {
            codec: "VORBIS",
            channels: parse_channels(token).or_else(|| next.and_then(parse_channels)),
        });
    }
    if token == "LPCM" || token.starts_with("PCM") {
        return Some(ParsedAudio {
            codec: "PCM",
            channels: parse_channels(token).or_else(|| next.and_then(parse_channels)),
        });
    }
    None
}

fn channel_pair_from_suffix(suffix: &str, next: Option<&str>) -> Option<String> {
    match suffix {
        "20" => Some("2.0".to_string()),
        "51" => Some("5.1".to_string()),
        "71" => Some("7.1".to_string()),
        _ => (suffix.len() == 1
            && suffix.bytes().all(|byte| byte.is_ascii_digit())
            && next.is_some_and(is_digit_str))
        .then(|| format!("{}.{}", suffix, next.unwrap_or_default())),
    }
}

fn channel_pair_from_codec_prefix(prefix: &str, token: &str, next: Option<&str>) -> Option<String> {
    let suffix = token.strip_prefix(prefix)?;
    channel_pair_from_suffix(suffix, next)
}

fn parse_fps(raw_title: &str) -> Option<f32> {
    // A number standing apart from the FPS word must be a standard frame rate;
    // otherwise ordinary numerals get claimed ("Top.10.FPS.Games" is not
    // 10fps). Fused forms ("60FPS") are explicit enough to accept any
    // plausible rate.
    const SEPARATED_FRAME_RATES: &[f32] = &[
        23.976, 24.0, 25.0, 29.97, 30.0, 48.0, 50.0, 59.94, 60.0, 72.0, 90.0, 100.0, 120.0, 144.0,
        165.0, 240.0, 300.0,
    ];
    let upper = raw_title.to_ascii_uppercase();
    let mut previous = None::<String>;
    let mut before_previous = None::<String>;
    for part in upper.split(|character: char| {
        character.is_ascii_whitespace()
            || matches!(
                character,
                '[' | ']' | '(' | ')' | '{' | '}' | '.' | '_' | '-'
            )
    }) {
        if part.is_empty() {
            continue;
        }
        if part == "FPS" {
            // Decimal rates split apart on the dot ("23.976" -> "23", "976"),
            // so try the rejoined pair before the single value.
            let rejoined = match (before_previous.as_deref(), previous.as_deref()) {
                (Some(int_part), Some(frac_part)) => {
                    format!("{int_part}.{frac_part}").parse::<f32>().ok()
                }
                _ => None,
            };
            let single = previous
                .as_deref()
                .and_then(|value| value.parse::<f32>().ok());
            for candidate in [rejoined, single].into_iter().flatten() {
                if SEPARATED_FRAME_RATES
                    .iter()
                    .any(|rate| (rate - candidate).abs() < 0.001)
                {
                    return Some(candidate);
                }
            }
            before_previous = None;
            previous = None;
            continue;
        }
        if let Some(value) = part.strip_suffix("FPS") {
            if let Ok(fps) = value.parse::<f32>()
                && (10.0..=300.0).contains(&fps)
            {
                return Some(fps);
            }
            before_previous = None;
            previous = None;
            continue;
        }
        if part.bytes().all(|byte| byte.is_ascii_digit()) {
            before_previous = previous.take();
            previous = Some(part.to_string());
        } else {
            before_previous = None;
            previous = None;
        }
    }
    None
}

/// The editions that mark a file as an alternate cut of a movie rather than
/// its ordinary release, as the parser spells them in `edition`. Only cuts
/// that change the film's content are listed; "Extended Theatrical Version
/// IMAX" is an extended cut and stays. The theatrical cut is the ordinary
/// release, and framing or presentation (IMAX, IMAX Enhanced, Open Matte),
/// restorations and labels (Remaster, Criterion, Hybrid, Restored,
/// Despecialized) are not alternate cuts, so all of those are absent.
const ALTERNATE_CUT_EDITIONS: &[&str] = &[
    "Director's Cut",
    "Directors",
    "Extended",
    "Extended Cut",
    "Extended Theatrical Version IMAX",
    "Special Edition",
    "Special Edition Remastered",
    "Unrated",
    "Uncut",
    "Final Cut",
    "Ultimate Cut",
    "Ultimate Edition",
    "Redux",
    "Alternate Ending",
    "Alternate Cut",
    "Fan Edit",
    "Assembly Cut",
];

/// Whether a parsed `edition` names an alternate cut of a movie.
pub fn is_alternate_cut_edition(edition: &str) -> bool {
    let edition = edition.trim();
    ALTERNATE_CUT_EDITIONS
        .iter()
        .any(|candidate| candidate.eq_ignore_ascii_case(edition))
}

fn parse_edition_at(tokens: &[String], index: usize) -> Option<(String, usize)> {
    let token = tokens.get(index)?.as_str();
    let next = tokens.get(index + 1).map(String::as_str);
    let third = tokens.get(index + 2).map(String::as_str);
    let fourth = tokens.get(index + 3).map(String::as_str);

    match token {
        "IMAX" if next == Some("ENHANCED") => Some(("IMAX Enhanced".to_string(), 2)),
        "IMAX" => Some(("IMAX".to_string(), 1)),
        "EXTENDED" => {
            if next == Some("THEATRICAL") && third == Some("VERSION") && fourth == Some("IMAX") {
                Some(("Extended Theatrical Version IMAX".to_string(), 4))
            } else if next == Some("CUT") {
                Some(("Extended Cut".to_string(), 2))
            } else {
                Some(("Extended".to_string(), 1))
            }
        }
        "UNRATED" => Some(("Unrated".to_string(), 1)),
        "THEATRICAL" => Some(("Theatrical".to_string(), 1)),
        "CRITERION" => Some(("Criterion".to_string(), 1)),
        "REMASTERED" | "REMASTER" => Some(("Remaster".to_string(), 1)),
        // fork (P55): HYBRID is no edition (not in Radarr's EditionRegex).
        "RESTORED" => Some(("Restored".to_string(), 1)),
        "DESPECIALIZED" => Some(("Despecialized".to_string(), 1)),
        "OPEN" if next == Some("MATTE") => Some(("Open Matte".to_string(), 2)),
        "FAN" if next == Some("EDIT") => Some(("Fan Edit".to_string(), 2)),
        "FINAL" if next == Some("CUT") => Some(("Final Cut".to_string(), 2)),
        "ASSEMBLY" if next == Some("CUT") => Some(("Assembly Cut".to_string(), 2)),
        "DIRECTORS" | "DIRECTOR" if next == Some("CUT") => Some(("Director's Cut".to_string(), 2)),
        "ULTIMATE" if next == Some("CUT") => Some(("Ultimate Cut".to_string(), 2)),
        "ULTIMATE" if next == Some("EDITION") => Some(("Ultimate Edition".to_string(), 2)),
        "REDUX" => Some(("Redux".to_string(), 1)),
        "SPECIAL" if next == Some("EDITION") && third == Some("REMASTERED") => {
            Some(("Special Edition Remastered".to_string(), 3))
        }
        "SPECIAL" if next == Some("EDITION") => Some(("Special Edition".to_string(), 2)),
        // Never a bare ALTERNATE, ALT or ENDING: only the whole phrase.
        "ALTERNATE" | "ALTERNATIVE" | "ALT" if next == Some("ENDING") => {
            Some(("Alternate Ending".to_string(), 2))
        }
        "ALTERNATE" | "ALTERNATIVE" if next == Some("CUT") => {
            Some(("Alternate Cut".to_string(), 2))
        }
        // An alternate theatrical version is another cut of the film, not
        // necessarily another ending, so it reads as an alternate cut.
        "ALTERNATE" | "ALTERNATIVE"
            if next == Some("THEATRICAL") && matches!(third, Some("VERSION" | "CUT")) =>
        {
            Some(("Alternate Cut".to_string(), 3))
        }
        _ => None,
    }
}

fn parse_anime_version(token: &str) -> Option<u32> {
    if token.len() >= 2
        && token.starts_with('V')
        && let Ok(version) = token[1..].parse::<u32>()
        && (2..=9).contains(&version)
    {
        return Some(version);
    }
    if let Some(position) = token.find('V')
        && position > 0
        && token[..position]
            .chars()
            .all(|character| character.is_ascii_digit())
        && let Ok(version) = token[position + 1..].parse::<u32>()
        && (2..=9).contains(&version)
    {
        return Some(version);
    }
    None
}

fn extract_trailing_version(fragment: &str) -> Option<u32> {
    let upper = fragment.to_ascii_uppercase();
    let bytes = upper.as_bytes();
    let length = bytes.len();
    if length >= 2
        && bytes[length - 2] == b'V'
        && let digit @ b'2'..=b'9' = bytes[length - 1]
    {
        return Some(u32::from(digit - b'0'));
    }
    None
}

pub(crate) fn normalize_source_for_service(
    source: Option<&str>,
    service: Option<&str>,
) -> Option<String> {
    // fork (P33a): the arrs keep a service WEBRip as WEBRip; the call sites
    // and `normalized_source` stay as the source-override seam (D85).
    let _ = (source, service);
    None
}

fn is_digit_str(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
}

#[cfg(test)]
mod scoped_metadata_tests {
    use super::*;
    use crate::{
        ContextFacetHint, ContextTitle, ReleaseParseContext, TokenRange, analyze_release_for_target,
    };

    fn context() -> ReleaseParseContext {
        ReleaseParseContext {
            facet_hint: ContextFacetHint::Anime,
            title: ContextTitle {
                name: "Known Anime".to_string(),
            },
            aliases: Vec::new(),
            known_years: Vec::new(),
            imdb_ids: Vec::new(),
            episodes: Vec::new(),
        }
    }

    fn scoped_candidate(input: &str, title_tokens: &[&str]) -> (Vec<Token>, ReleaseParseCandidate) {
        let lexed = crate::lex::lex_lossless(input);
        let mut candidate = analyze_release_for_target(input, &context())
            .best_candidate()
            .expect("candidate")
            .clone();
        candidate.zones.metadata_zone = Some(TokenRange {
            start_token: 0,
            end_token: lexed.tokens.len(),
        });
        candidate.zones.title_zones = title_tokens
            .iter()
            .map(|title| {
                let index = lexed
                    .tokens
                    .iter()
                    .position(|token| token.normalized == *title)
                    .expect("title token");
                TokenRange {
                    start_token: index,
                    end_token: index + 1,
                }
            })
            .collect();
        (lexed.tokens, candidate)
    }

    #[test]
    fn scoped_metadata_does_not_join_across_protected_or_bracket_boundaries() {
        let (tokens, candidate) = scoped_candidate(
            "[1080p] H Protected 264 [H] [264] [10] [bit]",
            &["1080P", "PROTECTED"],
        );
        let enrichment = enrich_candidate(&tokens, &candidate, "");

        assert!(
            metadata_tokens_for_candidate(&tokens, &candidate)
                .iter()
                .all(|(_, token)| !matches!(token.normalized.as_str(), "1080P" | "PROTECTED"))
        );
        assert!(enrichment.video_codec.is_none());
        assert!(enrichment.video_encoding.is_none());
        assert!(!enrichment.is_10bit);
    }

    fn parsed_languages(raw: &str) -> (Vec<String>, Vec<String>) {
        let mut target = context();
        target.facet_hint = ContextFacetHint::Movie;
        target.title.name = "Known Title".to_string();
        let parsed = crate::best_parse_for_target(raw, &target);
        (parsed.languages_audio, parsed.languages_subtitles)
    }

    fn parsed_hardcoded(raw: &str, title: &str) -> bool {
        let mut target = context();
        target.facet_hint = ContextFacetHint::Movie;
        target.title.name = title.to_string();
        crate::best_parse_for_target(raw, &target).is_hardcoded_subs
    }

    #[test]
    fn generic_subbed_markers_flag_hardcoded_subs() {
        // fork (P36a)
        for (raw, title) in [
            ("Movie.Title.2017.720p.SUBBED.HDRip.V2.XViD-26k.avi", "Movie Title"),
            ("(500).Days.Of.Movie.(2009).DTS.1080p.BluRay.x264.NLsubs", "(500) Days Of Movie"),
            ("Movie Title 2015 Marathi 1080p WebRip x264 AC3 5.1 ESubs [TMB]", "Movie Title"),
        ] {
            assert!(parsed_hardcoded(raw, title), "{raw}");
        }
        for raw in [
            "Movie.Title.2017.1080p.BluRay.x264.RoSubbed-playHD",
            "Movie.Title.2017.1080p.BluRay.x264.[Softsubs]",
            "Movie.Title.2017.1080p.BluRay.x264.[MultiSubs]",
            "Movie.Title.2017.1080p.BluRay.x264.ENG.SUBS",
            "Movie.Title.2017.1080p.BluRay.x264.Sub",
        ] {
            assert!(!parsed_hardcoded(raw, "Movie Title"), "{raw}");
        }
    }

    #[test]
    fn subbed_keeps_the_subtitle_language_scope() {
        // fork (P36a): SUBBED must fall through to the subtitle-scope handling.
        let (_, subtitles) = parsed_languages("Known.Title.2019.SUBBED.ENG.1080p");
        assert!(subtitles.iter().any(|l| l == "eng"), "{subtitles:?}");
    }

    #[test]
    fn hc_after_a_language_keeps_it_an_audio_language() {
        // Scene `KOREAN.HC` is Korean audio with burned-in English subtitles.
        for (raw, language) in [
            ("Known.Title.2019.KOREAN.HC.1080p.WEB-DL.H264-GRP", "kor"),
            ("Known Title (2019) [ENG] [HC] [1080p]", "eng"),
        ] {
            let (audio, subtitles) = parsed_languages(raw);
            assert_eq!(audio, vec![language.to_string()], "{raw}");
            assert!(subtitles.is_empty(), "{raw}: {subtitles:?}");
        }
    }

    #[test]
    fn hardsub_after_a_language_names_the_subtitle_language() {
        for raw in [
            "Known Title (2019) Eng Hardsub [1080p]",
            "Known Title (2019) [ENG HARDSUB] [1080p]",
        ] {
            let (audio, subtitles) = parsed_languages(raw);
            assert_eq!(subtitles, vec!["eng".to_string()], "{raw}");
            assert!(audio.is_empty(), "{raw}: {audio:?}");
        }
    }

    #[test]
    fn ukrainian_language_tokens_cover_codes_names_and_dub_affixes() {
        for token in [
            "UKR",
            "UKRAINIAN",
            "UKRDUB",
            "DUBUKR",
            "UKRDUBBED",
            "UKRAUDIO",
        ] {
            assert_eq!(parse_language_hint(token), Some("ukr"), "{token}");
        }
        // A fused subtitle affix names the language, but like every other
        // `<LANG>SUB` token it does not claim a track from the hint scan.
        assert_eq!(parse_language_token_with_affixes("UKRSUB"), Some("ukr"));
        assert_eq!(parse_language_hint("UKRSUB"), None);
        for token in ["UK", "UKDUB", "UKSUB"] {
            assert_eq!(parse_language_hint(token), None, "{token}");
        }
    }

    #[test]
    fn scoped_metadata_keeps_split_technical_tokens_in_one_bracket_scope() {
        let (tokens, candidate) = scoped_candidate("[H.264] [10bit]", &[]);
        let enrichment = enrich_candidate(&tokens, &candidate, "");

        assert_eq!(enrichment.video_codec.as_deref(), Some("H.264"));
        assert!(enrichment.is_10bit);
    }
    #[test]
    fn numbered_revision_tokens_and_real_aliases() {
        for (token, expected) in [
            ("PROPER", 1),
            ("REPACK", 1),
            ("RERIP", 1),
            ("REPACK2", 2),
            ("PROPER3", 3),
            ("REPACK17", 17),
            ("REAL.REPACK", 2),
            ("REAL.REAL.PROPER", 3),
            ("real.PROPER", 1),
            ("Real.Proper", 1),
            ("PROPER.REPACK", 1),
            ("REPACK3.REPACK2", 3),
            ("repack4", 4),
            ("REPACK0", 0),
            ("REPACK-2", 1),
            ("REPACK2147483648", 0),
            ("REPACKED", 0),
            // fork (P30a): the arrs read `rerip\d?`; RERIPPED is no revision,
            // and REAL still folds into a RERIP (D39, W-REAL)
            ("RERIP2", 2),
            ("RERIPPED", 0),
            ("PROPER.REAL.RERIP", 2),
        ] {
            let (tokens, candidate) = scoped_candidate(token, &[]);
            let metadata = enrich_candidate(&tokens, &candidate, "");
            assert_eq!(metadata.revision, expected, "{token}");
        }
        let (tokens, candidate) = scoped_candidate("RERIP2", &[]);
        assert!(
            enrich_candidate(&tokens, &candidate, "").is_repack,
            "RERIP2"
        );
    }
}
