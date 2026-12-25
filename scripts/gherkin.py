"""Write the grammar and the keywords of `ferridriver-bdd`'s Gherkin parser
from Cucumber's own.

python3 scripts/gherkin.py <gherkin checkout>
cargo fmt --all

Cucumber generates its parsers from `gherkin.berp`: a state machine over the
kinds of a line. This reads the machine off the JavaScript one, as data.
"""
import json, pathlib, re, sys, unicodedata

ROOT = pathlib.Path(sys.argv[1])
OUT = pathlib.Path('crates/ferridriver-bdd/src/gherkin')
HEAD = '//! Written by `scripts/gherkin.py` from <https://github.com/cucumber/gherkin>.\n\n'

# ---- The state machine ----

source = (ROOT / 'javascript/src/Parser.ts').read_text()
kind = lambda name: {'EOF': 'Eof', 'DocStringSeparator': 'DocStringSeparator'}.get(name, name)
lookaheads = {
    n: re.search(r'match_(\w+)\(context, token\)\) \{\s*match = true', body)[1]
    for n, body in re.findall(r'private lookahead_(\d+)\((.*?)\n  \}\n', source, re.S)
}
states = []
parts = re.split(r'private matchTokenAt_(\d+)\(token', source.split('private match_EOF')[0])
bodies = zip(parts[1::2], parts[2::2])
for number, body in bodies:
    number = int(number)
    expected = re.search(r'const expectedTokens = \[(.*?)\]', body, re.S)[1]
    moves, at = [], 0
    for m in re.finditer(r'if\(this\.match_(\w+)\(context, token\)\) \{(.*?)return (\d+);', body, re.S):
        ahead = re.search(r'this\.lookahead_(\d+)', m[2])
        do = []
        for call in re.finditer(r'this\.(startRule|endRule|build)\(context(?:, RuleType\.(\w+)|, token)?\)', m[2]):
            do.append({'startRule': f'Start(Node::{call[2]})', 'endRule': 'End', 'build': 'Build'}[call[1]])
        moves.append((kind(m[1]), kind(lookaheads[ahead[1]]) if ahead else None, do, int(m[3])))
    states.append((number, moves, re.findall(r'"#(\w+)"', expected)))
states.sort()
used = [n for n, _, _ in states]
accept = max(target for _, moves, _ in states for *_, target in moves)
names = re.search(r'export enum TokenType \{(.*?)\}', source, re.S)[1]
kinds = [kind(k) for k in re.findall(r'\w+', names) if k != 'None']
nodes = sorted({d[12:-1] for _, moves, _ in states for _, _, do, _ in moves for d in do if d.startswith('Start')})

out = [HEAD + '/// The kinds of a line.\n#[derive(Debug, Clone, Copy, PartialEq, Eq)]\npub(super) enum Kind {\n']
out += [f'  {k},\n' for k in kinds]
out += ['}\n\n/// What the lines make up.\n#[derive(Debug, Clone, Copy, PartialEq, Eq)]\npub(super) enum Node {\n  GherkinDocument,\n']
out += [f'  {n},\n' for n in nodes]
out += ['''}

pub(super) enum Do {
  Start(Node),
  End,
  Build,
}

/// A line of `kind` leads to the state `to`. Where `ahead` names a kind, only
/// if a line of it comes next, tags, comments and empty lines aside.
pub(super) struct Move {
  pub(super) kind: Kind,
  pub(super) ahead: Option<Kind>,
  pub(super) steps: &'static [Do],
  pub(super) to: usize,
}

pub(super) struct State {
  pub(super) moves: &'static [Move],
  /// What an error says was expected.
  pub(super) expected: &'static str,
}

use Do::{Build, End, Start};

''']
by_number = {n: (moves, expected) for n, moves, expected in states}
out.append(f'pub(super) static STATES: [State; {max(used) + 1}] = [\n')
for n in range(max(used) + 1):
    moves, expected = by_number.get(n, ([], []))
    out.append('  State {\n    moves: &[\n')
    for k, ahead, do, to in moves:
        a = f'Some(Kind::{ahead})' if ahead else 'None'
        out.append(f'      Move {{ kind: Kind::{k}, ahead: {a}, steps: &[{", ".join(do)}], to: {to} }},\n')
    text = ', '.join('#' + e for e in expected)
    out.append(f'    ],\n    expected: "{text}",\n  }},\n')
out.append('];\n')
(OUT / 'grammar.rs').write_text(''.join(out))

# ---- The keywords ----

def quoted(s):
    # As escapes where an editor might write the same letters another way.
    if unicodedata.normalize('NFC', s) != s:
        return '"' + ''.join(c if c.isascii() else f'\\u{{{ord(c):x}}}' for c in s) + '"'
    return json.dumps(s, ensure_ascii=False)


listed = lambda words: '&[' + ', '.join(quoted(w) for w in words) + ']'
length = lambda s: len(s.encode('utf-16-le')) // 2
TYPES = (('given', 'Context'), ('when', 'Action'), ('then', 'Outcome'), ('and', 'Conjunction'), ('but', 'Conjunction'))

out = [HEAD + '''use super::KeywordType;

/// The keywords of one language.
#[derive(Debug)]
pub struct Dialect {
  /// Its code, such as `en` or `pt`.
  pub code: &'static str,
  pub name: &'static str,
  pub native: &'static str,
  pub feature: &'static [&'static str],
  pub rule: &'static [&'static str],
  pub background: &'static [&'static str],
  pub scenario: &'static [&'static str],
  pub scenario_outline: &'static [&'static str],
  pub examples: &'static [&'static str],
  /// The keywords of a step, longest first.
  pub steps: &'static [(&'static str, KeywordType)],
}

''']
dialects = json.loads((ROOT / 'gherkin-languages.json').read_text())
out.append(f'pub(super) static DIALECTS: [Dialect; {len(dialects)}] = [\n')
for code, d in sorted(dialects.items()):
    types = {}
    for field, t in TYPES:
        for word in d[field]: types.setdefault(word, []).append(t)
    words = sorted([w for field, _ in TYPES for w in d[field]], key=lambda w: -length(w))
    steps = ', '.join(f'({quoted(w)}, KeywordType::{types[w][0] if len(types[w]) == 1 else "Unknown"})' for w in dict.fromkeys(words))
    out.append(f'''  Dialect {{
    code: {quoted(code)},
    name: {quoted(d["name"])},
    native: {quoted(d["native"])},
    feature: {listed(d["feature"])},
    rule: {listed(d["rule"])},
    background: {listed(d["background"])},
    scenario: {listed(d["scenario"])},
    scenario_outline: {listed(d["scenarioOutline"])},
    examples: {listed(d["examples"])},
    steps: &[{steps}],
  }},
''')
out.append('];\n')
(OUT / 'dialects.rs').write_text(''.join(out))
print(f'{len(states)} states to {accept}, {len(kinds)} kinds, {len(nodes)} nodes, {len(dialects)} languages')
