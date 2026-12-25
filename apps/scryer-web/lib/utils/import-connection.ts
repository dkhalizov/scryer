/** Why a source app cannot be checked yet, or null when it can. */
export function importConnectionBlocker(connection: {
  baseUrl: string;
  apiKey: string;
}): "setup.importUrlInvalid" | "setup.importApiKeyMissing" | null {
  const url = connection.baseUrl.trim();
  // Some browsers accept a space in the host and escape it.
  if (!/^https?:\/\/[^\s/]+/.test(url) || /\s/.test(url) || !URL.canParse(url))
    return "setup.importUrlInvalid";
  return connection.apiKey.trim().length >= 6
    ? null
    : "setup.importApiKeyMissing";
}

/**
 * The translation key for a failed check whose server sentence is written for
 * a log, or null when that sentence can be shown.
 */
export function importConnectionErrorKey(
  message: string | null | undefined,
): "setup.nothingAnswers" | "setup.notTheRightApp" | null {
  if (!message || /error sending request/i.test(message))
    return "setup.nothingAnswers";
  return /non-json/i.test(message) ? "setup.notTheRightApp" : null;
}
