type LabelTranslate = (key: string) => string;

/**
 * The words for a code that refused a release. Rules name their own codes, so
 * one without a text shows its name with spaces.
 */
export function blockCodeLabel(code: string, t: LabelTranslate): string {
  const key = `blockCode.${code}`;
  const label = t(key);
  return label === key ? code.replaceAll("_", " ") : label;
}
