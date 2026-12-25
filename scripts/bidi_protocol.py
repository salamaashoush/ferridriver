"""Write the types of `ferridriver-bidi-proto` from Playwright's own.

python3 scripts/bidi_protocol.py <playwright checkout>
cargo fmt --all

What `scripts/protocol.py` does for the other protocols. WebDriver BiDi is
written otherwise: a value is one of several by its `type`, and a command
may take one group of parameters or another. The first becomes an enum, the
second a struct in which what only one group has is optional.
"""
import re, sys, pathlib

DIR = 'packages/playwright-core/src/server/bidi/third_party'
FILES = ('bidiProtocolCore.ts', 'bidiProtocolPermissions.ts')
OUT = pathlib.Path(sys.argv[2] if len(sys.argv) > 2 else 'crates/ferridriver-bidi-proto/src')

# ---- What the files say ----

TOKEN = re.compile(r"""\s+|/\*.*?\*/|//[^\n]*|('(?:[^'\\]|\\.)*'|\.\.\.|[A-Za-z_$][\w$.]*|\d+|[{}()\[\];:?|&=,<>])""", re.S)


def lex(text):
    at, out = 0, []
    while at < len(text):
        m = TOKEN.match(text, at)
        assert m, text[at:at + 60]
        if m[1]: out.append(m[1])
        at = m.end()
    return out


class Parser:
    def __init__(self, tokens): self.t, self.i = tokens, 0
    def peek(self): return self.t[self.i] if self.i < len(self.t) else None
    def next(self): self.i += 1; return self.t[self.i - 1]
    def eat(self, x):
        if self.peek() != x: return False
        self.i += 1; return True

    def type(self):
        self.eat('|'); parts = [self.both()]
        while self.eat('|'): parts.append(self.both())
        null = ('name', 'null') in parts
        parts = list({str(p): p for p in parts if p != ('name', 'null')}.values())
        t = parts[0] if len(parts) == 1 else ('union', parts)
        return ('nullable', t) if null else t

    def both(self):
        parts = [self.postfix()]
        while self.eat('&'): parts.append(self.postfix())
        parts = [p for p in parts if p != ('name', 'Extensible')] or [('object', [])]
        return parts[0] if len(parts) == 1 else ('all', parts)

    def postfix(self):
        t = self.atom()
        while self.peek() == '[' and self.t[self.i + 1] == ']':
            self.i += 2; t = ('array', t)
        return t

    def atom(self):
        x = self.next()
        if x == '(':
            t = self.type(); assert self.next() == ')'; return t
        if x[0] == "'": return ('lit', x[1:-1])
        if x.isdigit(): return ('name', 'JsUint')
        if x == '{':
            fields = []
            while not self.eat('}'):
                if self.eat('['):
                    while self.next() != ']': pass
                    assert self.next() == ':'; value = self.type(); self.eat(';'); assert self.eat('}')
                    return ('map', value)
                name = self.next().strip("'"); optional = self.eat('?'); assert self.next() == ':', name
                fields.append((name, optional, self.type())); self.eat(';')
            return ('object', fields)
        if x == '[':
            # `[...T[]]` and `[T, ...T[]]` are lists, `[A, B]` a pair.
            rest, items = None, []
            while not self.eat(']'):
                if self.eat('...'): rest = self.type()
                else: items.append(self.type())
                self.eat(',')
            return rest or (('array', items[0]) if len(items) == 1 else ('tuple', items))
        return ('name', x)


TYPES, ORDER = {}, []
for file in FILES:
    source = (pathlib.Path(sys.argv[1]) / DIR / file).read_text()
    for m in re.finditer(r'^export namespace (\w+) \{\n(.*?)\n\}\n', source, re.S | re.M):
        body = m[2].strip()
        if e := re.match(r'export const enum (\w+) \{(.*)\}$', body, re.S):
            key, t = (m[1], e[1]), ('union', [('lit', x) for x in re.findall(r"= '([^']*)'", e[2])])
        else:
            p = Parser(lex(body)); assert p.next() == 'export' and p.next() == 'type'
            key = (m[1], p.next()); assert p.next() == '='; t = p.type()
        TYPES[key] = t; ORDER.append(key)

# What a browser has beside the standard.
TYPES[('BrowsingContext', 'GetTreeParameters')][1].append(('moz:scope', True, ('name', 'string')))
# Theirs to fill in: a browser may be asked for more than the standard has,
# and answers with all it is.
TYPES[('Session', 'NewParameters')] = ('object', [('capabilities', False, ('name', 'any'))])
TYPES[('Session', 'NewResult')] = ('object', [('sessionId', False, ('name', 'string')), ('capabilities', False, ('name', 'any'))])

# ---- Names ----

KEYWORDS = {'type', 'override', 'where', 'match', 'ref', 'in', 'this', 'final'}
RENAMED = {'this': 'this'}


def snake(name):
    name = re.sub(r'(?<=[a-z0-9])(?=[A-Z])|(?<=[A-Z])(?=[A-Z][a-z])', '_', re.sub(r'\W+', '_', name)).lower()
    return f'r#{name}' if name in KEYWORDS - {'this'} else name


def camel(field):
    first, *rest = field.removeprefix('r#').split('_')
    return first + ''.join(w.title() for w in rest)


def pascal(name): return ''.join(w[:1].upper() + w[1:] for w in re.split(r'[^A-Za-z0-9]+', name) if w)


VARIANT = {'-0': 'NegativeZero', '-Infinity': 'NegativeInfinity', 'NaN': 'NaN'}
# The enums that have no name of their own.
NAMED = {
    'NumberValueValue': 'Number', 'MappingLocalValueKey': 'LocalKey', 'MappingRemoteValueKey': 'RemoteKey',
    'SetCacheBehaviorCacheBehavior': 'CacheBehavior', 'SetScrollbarTypeOverrideScrollbarType': 'ScrollbarType',
    'ClientWindowInfoState': 'ClientWindowState', 'SetClientWindowStateState': 'ClientWindowState',
}
# Members of a union that have another name where they stand by themselves.
ALONE = {'ChannelValue': 'ChannelArgument'}
READ = {'NodeRemoteValue'}
# What is written into a command, where null is not the same as nothing.
RESETS = {'MediaFeatures'}
# What names something must be there; any other plain field may be missing
# or null, from a browser that is behind the standard or has none to tell.
IDS = {'BrowsingContext.BrowsingContext', 'Network.Request'}
# The types that have a default, and those of them that hold an id: what is
# one of these has to be there too.
DEFAULTS, STRICT = set(), set()
# Writes a number as the browser itself would.
NUMBER = 'crate::values::number'

# ---- Shapes ----


def named(t, domain):
    """The type a name stands for, and where it is."""
    if t[0] != 'name' or t[1] in ('string', 'boolean', 'number', 'any', 'JsUint', 'JsInt', 'true', 'false'): return None
    key = tuple(t[1].split('.')) if '.' in t[1] else (domain, t[1])
    return key if key in TYPES else None


def solid(t, domain):
    """`t` with the name taken off."""
    while key := named(t, domain): t, domain = TYPES[key], key[0]
    return t, domain


def branches(t, domain):
    """The members of a union, those of the unions in it included."""
    s, d = solid(t, domain)
    if s[0] != 'union': return [(t, domain)]
    return [b for x in s[1] for b in branches(x, d)]


def merged(options):
    """One list of fields for any of several: one is optional that some of
    them leave out, and a literal is any of those it may be."""
    order, seen = [], {}
    for fields in options:
        for n, o, t, d in fields:
            if n not in seen: order.append(n); seen[n] = []
            seen[n].append((o, t, d))
    out = []
    for n in order:
        told = seen[n]; o, t, d = told[0]
        literals = [x for _, u, e in told for x, _ in branches(u, e)]
        if len(told) > 1 and all(x[0] == 'lit' for x in literals): t = ('union', list(dict.fromkeys(literals)))
        elif len(told) > 1 and any(solid(u, e)[0] == ('name', 'string') for _, u, e in told): t = ('name', 'string')
        out.append((n, len(told) < len(options) or any(o for o, _, _ in told), t, d))
    return out


def fields_of(t, domain):
    """The fields of an object, or of any of several; `None` for what is not one."""
    s, d = solid(t, domain)
    if s[0] == 'object': return [(n, o, x, d) for n, o, x in s[1]]
    if s[0] == 'all':
        parts = [fields_of(p, d) for p in s[1]]
        return None if None in parts else [f for p in parts for f in p]
    if s[0] == 'union':
        parts = [fields_of(p, e) for p, e in branches(s, d)]
        return None if None in parts else merged(parts)
    return None


def tag_of(members):
    """The field that tells the members of a union apart."""
    told = [fields_of(t, d) for t, d in members]
    if None in told: return None
    for n, _, _, _ in told[0]:
        literals = [next((x for m, o, x, _ in f if m == n and x[0] == 'lit' and not o), None) for f in told]
        if None not in literals and len(set(literals)) == len(literals): return n
    return None


# ---- Rust ----


class Domain:
    def __init__(self, name): self.name, self.items, self.done, self.structs = name, [], {}, {}


DOMAINS = {d: Domain(d) for d, _ in ORDER}
PLAIN = {'string': 'String', 'boolean': 'bool', 'true': 'bool', 'false': 'bool', 'number': 'f64', 'JsUint': 'u64', 'JsInt': 'i64', 'any': 'serde_json::Value'}
here = lambda key, domain, name: name if key[0] == domain else f'crate::{snake(key[0])}::{name}'


def path(ty, domain):
    """Where the type written `ty` in a file of `domain` is."""
    return ty.removeprefix('crate::') if ty.startswith('crate::') else f'{snake(domain)}::{ty}'


def has_default(ty, domain):
    return bool(re.match(r"Option<|Vec<|&'a |std::", ty)) or ty in PLAIN.values() or path(ty, domain) in DEFAULTS


def rust(t, domain, name, inside, borrow=False):
    """`t` as Rust has it, for a file of the domain `inside`."""
    if key := named(t, domain):
        s = TYPES[key]
        if s[0] in ('name', 'array', 'tuple', 'nullable', 'map'): return rust(s, key[0], key[1], inside, borrow)
        return here(key, inside, define(key[1], s, key[0]))
    k = t[0]
    if k == 'name': return "&'a str" if borrow and t[1] == 'string' else "&'a serde_json::Value" if borrow and t[1] == 'any' else PLAIN[t[1]]
    if k == 'nullable': return f'Option<{rust(t[1], domain, name, inside, borrow)}>'
    if k == 'map': return f'std::collections::BTreeMap<String, {rust(t[1], domain, name, inside)}>'
    if k == 'tuple': return '(' + ', '.join(rust(x, domain, name + ('Key' if i == 0 else ''), inside) for i, x in enumerate(t[1])) + ')'
    if k == 'array':
        item = rust(t[1], domain, name, inside)
        if borrow and item == 'String': item = "&'a str"
        return f"&'a [{item}]" if borrow else f'Vec<{item}>'
    return here((domain, name), inside, define(NAMED.get(name, name), t, domain))


def define(name, t, domain):
    out = DOMAINS[domain]
    if name in out.done:
        # Two of the same name without one of their own.
        if out.done[name] == t: return name
        return define(name + 'Kind', t, domain)
    out.done[name] = t
    if t[0] in ('object', 'all'):
        fields = fields_of(t, domain)
        tag = next((f for f in fields if f[2][0] == 'lit' and not f[1]), None)
        if not tag: struct(name, fields, domain); return name
        # One of a union that is also used by itself, where it has to say
        # what it is. One only ever read need not.
        rest, own = [f for f in fields if f is not tag], ALONE.get(name, name)
        attr = '' if own == name and name in READ else f'#[serde(tag = "{tag[0]}", rename = "{tag[2][1]}")]\n'
        struct(own, rest, domain, attr=attr); return own
    # Beside a plain value, a union within stays what it is.
    simple = any(x[0] == 'name' and x[1] in PLAIN for x in t[1])
    members = [(x, domain) for x in t[1]] if simple else branches(t, domain)
    literals = [m[0][1] for m in members if m[0][0] == 'lit']
    others = [m for m in members if m[0][0] != 'lit']
    if literals:
        body = ''.join(f'  #[serde(rename = "{x}")]\n  {VARIANT.get(x) or pascal(x)},\n' for x in literals)
        body += ''.join(f'  #[serde(untagged)]\n  Of({rust(x, d, name, domain)}),\n' for x, d in others)
        copy = '' if others else 'Copy, Default, Eq, '
        if not others:
            body += '  /// One this protocol does not have.\n  #[default]\n  #[serde(other)]\n  Unknown,\n'
            DEFAULTS.add(path(name, domain))
        out.items.append(f'#[derive(Debug, Clone, {copy}PartialEq, Serialize, Deserialize)]\npub enum {name} {{\n{body}}}\n')
        return name
    tagged = [m for m in members if (f := fields_of(*m)) and any(x[0] == 'lit' for _, _, x, _ in f)]
    if tag := tag_of(tagged) if tagged else None:
        body = ''
        for x, d in tagged:
            fields = fields_of(x, d); lit = next(y[1] for n, _, y, _ in fields if n == tag)
            rest = [f for f in fields if f[0] != tag]
            holds = ''
            if rest:
                key = named(x, d); own = key[1] if key else name + pascal(lit)
                struct(own, rest, key[0] if key else domain); holds = f'({here(key or (domain, own), domain, own)})'
            body += f'  #[serde(rename = "{lit}")]\n  {pascal(lit)}{holds},\n'
        closed = len(tagged) == len(members)
        if closed:
            body += '  /// One this protocol does not have.\n  #[default]\n  #[serde(other)]\n  Unknown,\n'
            DEFAULTS.add(path(name, domain))
        for x, d in [m for m in members if m not in tagged]:
            held = rust(x, d, name, domain); body += f'  #[serde(untagged)]\n  {held.split("::")[-1]}({held}),\n'
        out.items.append(f'#[derive(Debug, Clone, {"Default, " if closed else ""}PartialEq, Serialize, Deserialize)]\n#[serde(tag = "{tag}")]\npub enum {name} {{\n{body}}}\n')
        return name
    if fields := fields_of(t, domain):
        struct(name, fields, domain); return name
    body = ''
    for x, d in members:
        held = rust(x, d, name, domain); own = pascal({'String': 'Text', 'f64': 'Number', 'u64': 'Number'}.get(held, held.split('::')[-1]))
        # The key of a map, beside text.
        if own.endswith('Value'): held = f'Box<{held}>'
        body += (f'  #[serde(serialize_with = "{NUMBER}")]\n' if held == 'f64' else '') + f'  {own}({held}),\n'
    out.items.append(f'#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]\n#[serde(untagged)]\npub enum {name} {{\n{body}}}\n')
    return name


def struct(name, fields, domain, borrow=False, extra='', attr=''):
    out = DOMAINS[domain]
    if name in out.structs:
        assert out.structs[name] == str(fields), (domain, name); return
    out.structs[name] = str(fields)
    at, lines, held, plain_all = len(out.items), [], False, True
    out_path = path(name, domain)
    for n, optional, t, d in fields:
        ty = rust(t, d, name.removesuffix('Parameters') + pascal(n), domain, borrow)
        attrs = [] if camel(snake(n)) == n else [f'rename = "{n}"']
        if ty == name or name in ('NodeProperties',) and ty == 'NodeRemoteValue': ty = f'Box<{ty}>'
        if ty == f'Option<{name}>' or name == 'NodeProperties' and ty == 'Option<NodeRemoteValue>': ty = f'Option<Box<{ty[7:-1]}>>'
        if ty == 'f64': attrs.append(f'serialize_with = "{NUMBER}{"_if_any" if optional else ""}"')
        if optional:
            if ty.startswith('Option<') and not borrow and name not in RESETS: pass
            else: ty = f'Option<{ty}>'
            attrs.append('skip_serializing_if = "Option::is_none"')
        elif not has_default(ty, domain): plain_all = False
        elif '.'.join(named(t, d) or ()) in IDS or path(ty, domain) in STRICT: STRICT.add(out_path)
        elif not borrow: attrs.append('default, deserialize_with = "crate::or_default"')
        held |= "'a" in ty
        lines.append((f'  #[serde({", ".join(attrs)})]\n' if attrs else '') + f'  pub {snake(n)}: {ty},\n')
    if plain_all: DEFAULTS.add(out_path)
    derive = 'Debug, Clone, ' + ('Default, ' if plain_all else '') + 'PartialEq, Serialize' + ('' if borrow else ', Deserialize')
    body = '{\n' + ''.join(lines) + '}' if lines else '{}'
    life = "<'a>" if held else ''
    out.items.append(f'#[derive({derive})]\n#[serde(rename_all = "camelCase")]\n{attr}pub struct {name}{life} {body}\n')
    if extra: out.items.append(extra.replace('SELF', name + ("<'_>" if held else '')))


events, commands = [], 0
for domain, name in ORDER:
    t = TYPES[(domain, name)]
    if t[0] != 'object': continue
    told = {n: x for n, _, x in t[1]}
    if set(told) != {'method', 'params'}: continue
    method = told['method'][1]
    result = (domain, name + 'Result')
    fields = fields_of(told['params'], domain) if named(told['params'], domain) else []
    if result in TYPES or domain == 'Permissions':
        commands += 1
        answer = TYPES.get(result, ('name', 'EmptyResult'))
        response = 'EmptyResponse'
        if answer != ('name', 'EmptyResult') and fields_of(answer, domain) != []: response = rust(('name', f'{domain}.{result[1]}'), domain, result[1], domain)
        struct(name, fields, domain, True, f'impl Command for SELF {{\n  const METHOD: &\'static str = "{method}";\n  type Response = {response};\n}}\n')
    else:
        key = named(told['params'], domain); s = TYPES[key]
        held = rust(told['params'], domain, name, domain)
        events.append((domain, name, method, held if held.startswith('crate::') else f'{snake(domain)}::{held}'))

for d, D in DOMAINS.items():
    if not D.items: continue
    text = '\n'.join(D.items)
    use = [x for x in ('Command', 'EmptyResponse') if re.search(rf'\b{x}\b', text)]
    head = f'//! The `{d[:1].lower() + d[1:]}` module.\n\nuse serde::{{{"Deserialize, " if "Deserialize" in text else ""}Serialize}};\n'.replace('{Serialize}', 'Serialize')
    if use: head += '\nuse crate::' + (use[0] if len(use) == 1 else '{' + ', '.join(use) + '}') + ';\n'
    (OUT / f'{snake(d)}.rs').write_text(head + '\n' + text)

variants = ''.join(f'  {d}{n}({t.removeprefix("crate::")}),\n' for d, n, _, t in events)
arms = ''.join(f'      "{m}" => Self::{d}{n}(serde_json::from_slice(params)?),\n' for d, n, m, _ in events)
uses = ', '.join(['Event', *sorted({t.removeprefix('crate::').split('::')[0] for *_, t in events})])
(OUT / 'events.rs').write_text(f'''//! What the browser and its pages tell of.

use crate::{{{uses}}};

/// An event by its name, with what it says.
#[derive(Debug, Clone)]
pub enum BidiEvent {{
{variants}}}

impl Event for BidiEvent {{
  fn parse(method: &str, params: &[u8]) -> Result<Option<Self>, serde_json::Error> {{
    Ok(Some(match method {{
{arms}      _ => return Ok(None),
    }}))
  }}
}}
''')
print(commands, 'commands', len(events), 'events')
