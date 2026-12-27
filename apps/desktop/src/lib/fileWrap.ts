// Only the preference key is persisted. Use the final filename, not the
// tokenizer language, preview renderer, project or contents of the file.
export function fileWrapPreference(path: string): 'wrapFileLines' | 'wrapProseLines' {
  const name = path.slice(Math.max(path.lastIndexOf('/'), path.lastIndexOf('\\')) + 1);
  const prose = (name.lastIndexOf('.') > 0 && /\.(?:md|markdown|mdx|txt|rst|adoc)$/i.test(name)) ||
    /^(?:LICENSE|LICENCE|README|COPYING|NOTICE|AUTHORS|CHANGELOG|CONTRIBUTORS|PATENTS)(?:[-_][^.]*)?$/i.test(name);
  return prose ? 'wrapProseLines' : 'wrapFileLines';
}

export function fileWrapLabel(path: string, wrapping = false) {
  const target = fileWrapPreference(path) === 'wrapProseLines' ? 'prose lines' : 'file lines';
  return (wrapping ? 'Stop wrapping ' : 'Wrap ') + target;
}
