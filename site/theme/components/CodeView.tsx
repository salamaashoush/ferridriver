import type { CodeLanguage } from '../data/landingData';

interface Token {
  type:
    | 'plain'
    | 'comment'
    | 'string'
    | 'keyword'
    | 'type'
    | 'number'
    | 'attr'
    | 'fn'
    | 'key';
  value: string;
}

const RUST_KEYWORDS = new Set([
  'as',
  'async',
  'await',
  'const',
  'crate',
  'else',
  'enum',
  'extern',
  'false',
  'fn',
  'for',
  'if',
  'impl',
  'in',
  'let',
  'loop',
  'match',
  'mod',
  'move',
  'mut',
  'pub',
  'ref',
  'return',
  'self',
  'Self',
  'static',
  'struct',
  'super',
  'trait',
  'true',
  'type',
  'use',
  'where',
  'while',
]);

const TS_KEYWORDS = new Set([
  'as',
  'async',
  'await',
  'const',
  'else',
  'export',
  'false',
  'for',
  'from',
  'function',
  'if',
  'import',
  'in',
  'let',
  'new',
  'null',
  'of',
  'return',
  'true',
  'try',
  'type',
  'typeof',
  'undefined',
  'var',
  'void',
  'while',
]);

const GHERKIN_KEYWORDS = new Set([
  'Feature',
  'Background',
  'Scenario',
  'Outline',
  'Examples',
  'Given',
  'When',
  'Then',
  'And',
  'But',
]);

const BASH_KEYWORDS = new Set([
  'ferridriver',
  'cargo',
  'claude',
  'curl',
  'npm',
  'bun',
  'bash',
]);

function tokenizeLine(line: string, language: CodeLanguage): Token[] {
  if (language === 'gherkin') {
    const tokens: Token[] = [];
    const trimmed = line.trimStart();
    if (trimmed.startsWith('#')) {
      return [{ type: 'comment', value: line }];
    }
    const regex = /("[^"]*"|'[^']*'|\b[A-Z][a-z]+\b:?|@[a-zA-Z0-9_-]+)/g;
    let lastIndex = 0;
    let match = regex.exec(line);
    while (match !== null) {
      if (match.index > lastIndex) {
        tokens.push({
          type: 'plain',
          value: line.slice(lastIndex, match.index),
        });
      }
      const val = match[0];
      const cleanKw = val.endsWith(':') ? val.slice(0, -1) : val;
      if (val.startsWith('"') || val.startsWith("'")) {
        tokens.push({ type: 'string', value: val });
      } else if (val.startsWith('@')) {
        tokens.push({ type: 'attr', value: val });
      } else if (GHERKIN_KEYWORDS.has(cleanKw)) {
        tokens.push({ type: 'keyword', value: val });
      } else {
        tokens.push({ type: 'plain', value: val });
      }
      lastIndex = regex.lastIndex;
      match = regex.exec(line);
    }
    if (lastIndex < line.length) {
      tokens.push({ type: 'plain', value: line.slice(lastIndex) });
    }
    return tokens.length > 0 ? tokens : [{ type: 'plain', value: '' }];
  }

  if (language === 'toml') {
    const trimmed = line.trimStart();
    if (trimmed.startsWith('#')) {
      return [{ type: 'comment', value: line }];
    }
    if (trimmed.startsWith('[')) {
      return [{ type: 'attr', value: line }];
    }
    const eqIdx = line.indexOf('=');
    if (eqIdx > 0) {
      const left = line.slice(0, eqIdx);
      const right = line.slice(eqIdx + 1);
      const tokens: Token[] = [
        { type: 'key', value: left },
        { type: 'plain', value: '=' },
      ];
      const rTrim = right.trim();
      if (rTrim.startsWith('"') || rTrim.startsWith("'")) {
        tokens.push({ type: 'string', value: right });
      } else if (/^\d+$/.test(rTrim)) {
        tokens.push({ type: 'number', value: right });
      } else if (rTrim === 'true' || rTrim === 'false') {
        tokens.push({ type: 'keyword', value: right });
      } else {
        tokens.push({ type: 'plain', value: right });
      }
      return tokens;
    }
    return [{ type: 'plain', value: line }];
  }

  if (language === 'json') {
    const tokens: Token[] = [];
    const regex = /("[^"]*")(\s*:)?|\b(true|false|null)\b|\b\d+\b/g;
    let lastIndex = 0;
    let match = regex.exec(line);
    while (match !== null) {
      if (match.index > lastIndex) {
        tokens.push({
          type: 'plain',
          value: line.slice(lastIndex, match.index),
        });
      }
      if (match[1] && match[2]) {
        tokens.push({ type: 'key', value: match[1] });
        tokens.push({ type: 'plain', value: match[2] });
      } else if (match[1]) {
        tokens.push({ type: 'string', value: match[1] });
      } else if (match[3]) {
        tokens.push({ type: 'keyword', value: match[3] });
      } else {
        tokens.push({ type: 'number', value: match[0] });
      }
      lastIndex = regex.lastIndex;
      match = regex.exec(line);
    }
    if (lastIndex < line.length) {
      tokens.push({ type: 'plain', value: line.slice(lastIndex) });
    }
    return tokens.length > 0 ? tokens : [{ type: 'plain', value: '' }];
  }

  if (language === 'bash') {
    const trimmed = line.trimStart();
    if (trimmed.startsWith('#')) {
      return [{ type: 'comment', value: line }];
    }
    const tokens: Token[] = [];
    const regex =
      /("[^"]*"|'[^']*'|--?[a-zA-Z0-9-]+|\$[A-Z0-9_]+|\b[A-Z][A-Z0-9_]+(?==)|\b[a-z][a-zA-Z0-9_-]*\b)/g;
    let lastIndex = 0;
    let match = regex.exec(line);
    while (match !== null) {
      if (match.index > lastIndex) {
        tokens.push({
          type: 'plain',
          value: line.slice(lastIndex, match.index),
        });
      }
      const val = match[0];
      if (val.startsWith('"') || val.startsWith("'")) {
        tokens.push({ type: 'string', value: val });
      } else if (val.startsWith('-')) {
        tokens.push({ type: 'attr', value: val });
      } else if (val.startsWith('$') || /^[A-Z][A-Z0-9_]+$/.test(val)) {
        tokens.push({ type: 'type', value: val });
      } else if (BASH_KEYWORDS.has(val)) {
        tokens.push({ type: 'keyword', value: val });
      } else {
        tokens.push({ type: 'plain', value: val });
      }
      lastIndex = regex.lastIndex;
      match = regex.exec(line);
    }
    if (lastIndex < line.length) {
      tokens.push({ type: 'plain', value: line.slice(lastIndex) });
    }
    return tokens.length > 0 ? tokens : [{ type: 'plain', value: '' }];
  }

  // Rust & TypeScript tokenizer
  const kwSet = language === 'rust' ? RUST_KEYWORDS : TS_KEYWORDS;
  const tokens: Token[] = [];
  const regex =
    /(\/\/.*$|#\[[^\]]*\]|"[^"]*"|'[^']*'|`[^`]*`|\b\d+(?:\.\d+)?\b|\b[A-Z][A-Za-z0-9_]*\b|\b[a-z_][a-zA-Z0-9_]*!?(?=\s*\()|\b[a-z_][a-zA-Z0-9_]*\b)/g;
  let lastIndex = 0;
  let match = regex.exec(line);
  while (match !== null) {
    if (match.index > lastIndex) {
      tokens.push({
        type: 'plain',
        value: line.slice(lastIndex, match.index),
      });
    }
    const val = match[0];
    if (val.startsWith('//')) {
      tokens.push({ type: 'comment', value: val });
    } else if (val.startsWith('#[')) {
      tokens.push({ type: 'attr', value: val });
    } else if (
      val.startsWith('"') ||
      val.startsWith("'") ||
      val.startsWith('`')
    ) {
      tokens.push({ type: 'string', value: val });
    } else if (/^\d/.test(val)) {
      tokens.push({ type: 'number', value: val });
    } else if (kwSet.has(val)) {
      tokens.push({ type: 'keyword', value: val });
    } else if (/^[A-Z]/.test(val)) {
      tokens.push({ type: 'type', value: val });
    } else if (val.endsWith('!') || line[regex.lastIndex] === '(') {
      tokens.push({ type: 'fn', value: val });
    } else {
      tokens.push({ type: 'plain', value: val });
    }
    lastIndex = regex.lastIndex;
    match = regex.exec(line);
  }
  if (lastIndex < line.length) {
    tokens.push({ type: 'plain', value: line.slice(lastIndex) });
  }
  return tokens.length > 0 ? tokens : [{ type: 'plain', value: '' }];
}

interface CodeLineEntry {
  number: number;
  tokens: Array<Token & { offset: number }>;
}

function buildLines(code: string, language: CodeLanguage): CodeLineEntry[] {
  const rawLines = code.split('\n');
  const result: CodeLineEntry[] = [];
  for (let i = 0; i < rawLines.length; i++) {
    const rawTokens = tokenizeLine(rawLines[i], language);
    let offset = 0;
    const tokens = rawTokens.map((tok) => {
      const entry = { ...tok, offset };
      offset += tok.value.length || 1;
      return entry;
    });
    result.push({ number: i + 1, tokens });
  }
  return result;
}

interface CodeViewProps {
  code: string;
  language: CodeLanguage;
  showLineNumbers?: boolean;
}

export function CodeView({
  code,
  language,
  showLineNumbers = true,
}: CodeViewProps) {
  const lines = buildLines(code, language);

  return (
    <pre className="fd-codeview" data-lang={language}>
      <code>
        {lines.map((line) => (
          <span key={line.number} className="fd-code-line">
            {showLineNumbers && (
              <span className="fd-code-ln" aria-hidden="true">
                {line.number}
              </span>
            )}
            <span className="fd-code-content">
              {line.tokens.map((tok) =>
                tok.type === 'plain' ? (
                  <span key={tok.offset}>{tok.value}</span>
                ) : (
                  <span key={tok.offset} className={`fd-tok-${tok.type}`}>
                    {tok.value}
                  </span>
                ),
              )}
            </span>
          </span>
        ))}
      </code>
    </pre>
  );
}
