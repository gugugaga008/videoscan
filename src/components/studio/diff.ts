export interface DiffPart {
  text: string;
  added: boolean;
}

function phraseTokens(text: string): string[] {
  // Intl word segmentation understands Chinese phrases and keeps English words intact.
  const tokens = typeof Intl.Segmenter === "function"
    ? Array.from(new Intl.Segmenter("zh", { granularity: "word" }).segment(text), (item) => item.segment)
    : text.match(/[\p{Script=Han}]|[\p{L}\p{N}_]+|\s+|[^\s]/gu) ?? [];
  if (tokens.length <= 1600) return tokens;
  // Bound the LCS table for unusually long reports, while preserving every character.
  const stride = Math.ceil(tokens.length / 1600);
  return Array.from({ length: Math.ceil(tokens.length / stride) }, (_, index) =>
    tokens.slice(index * stride, (index + 1) * stride).join(""));
}

/** LCS of Chinese phrases/English words; only additions in the final text are highlighted. */
export function diffPhrases(before: string, after: string): DiffPart[] {
  if (!after) return [];
  if (before === after) return [{ text: after, added: false }];
  const oldTokens = phraseTokens(before);
  const newTokens = phraseTokens(after);
  const columns = newTokens.length + 1;
  const table = new Uint16Array((oldTokens.length + 1) * columns);
  for (let oldIndex = oldTokens.length - 1; oldIndex >= 0; oldIndex--) {
    for (let newIndex = newTokens.length - 1; newIndex >= 0; newIndex--) {
      table[oldIndex * columns + newIndex] = oldTokens[oldIndex] === newTokens[newIndex]
        ? table[(oldIndex + 1) * columns + newIndex + 1] + 1
        : Math.max(table[(oldIndex + 1) * columns + newIndex], table[oldIndex * columns + newIndex + 1]);
    }
  }
  const unchanged = new Set<number>();
  let oldIndex = 0;
  let newIndex = 0;
  while (oldIndex < oldTokens.length && newIndex < newTokens.length) {
    if (oldTokens[oldIndex] === newTokens[newIndex]) {
      unchanged.add(newIndex++);
      oldIndex++;
    } else if (table[(oldIndex + 1) * columns + newIndex] >= table[oldIndex * columns + newIndex + 1]) {
      oldIndex++;
    } else {
      newIndex++;
    }
  }
  const result: DiffPart[] = [];
  newTokens.forEach((text, index) => {
    const added = !unchanged.has(index);
    const last = result.at(-1);
    if (last && last.added === added) last.text += text;
    else result.push({ text, added });
  });
  return result;
}
