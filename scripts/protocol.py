"""Write the types of a browser's protocol crate from Playwright's own.

python3 scripts/protocol.py <firefox|webkit> <playwright checkout>
cargo fmt --all

Firefox gets the whole of its protocol. WebKit's is far larger, and gets
the commands and events that `METHODS` names.
"""
import json, re, sys, os, pathlib
METHODS = {'webkit': """
Console.enable Console.messageAdded Console.messageRepeatCountUpdated
DOM.describeNode DOM.resolveNode DOM.setInputFiles DOM.scrollIntoViewIfNeeded DOM.getContentQuads
Dialog.enable Dialog.handleJavaScriptDialog Dialog.javascriptDialogOpening Dialog.javascriptDialogClosed
Emulation.grantPermissions Emulation.resetPermissions Emulation.setActiveAndFocused Emulation.setAuthCredentials
Emulation.setDeviceMetricsOverride Emulation.setJavaScriptEnabled Emulation.setOrientationOverride
Heap.gc
Input.dispatchKeyEvent Input.dispatchMouseEvent Input.dispatchTapEvent Input.dispatchWheelEvent
Network.addInterception Network.enable Network.getResponseBody Network.interceptContinue
Network.interceptRequestWithError Network.interceptRequestWithResponse Network.interceptWithRequest
Network.loadingFailed Network.loadingFinished Network.requestIntercepted Network.requestWillBeSent
Network.responseReceived Network.setEmulateOfflineState Network.setExtraHTTPHeaders
Network.setInterceptionEnabled Network.setResourceCachingDisabled Network.webSocketClosed
Network.webSocketCreated Network.webSocketFrameError Network.webSocketFrameReceived Network.webSocketFrameSent
Network.webSocketHandshakeResponseReceived Network.webSocketWillSendHandshakeRequest
Page.createUserWorld Page.domContentEventFired Page.enable Page.fileChooserOpened Page.frameAttached
Page.frameDetached Page.frameNavigated Page.getResourceTree Page.goBack Page.goForward Page.insertText
Page.loadEventFired Page.navigatedWithinDocument Page.overridePlatform Page.overrideSetting
Page.overrideUserAgent Page.overrideUserPreference Page.reload Page.setBootstrapScript Page.setBypassCSP
Page.setDefaultBackgroundColorOverride Page.setEmulatedMedia Page.setForcedColors
Page.setInterceptFileChooserDialog Page.setScreenSizeOverride Page.setTimeZone Page.setTouchEmulationEnabled
Page.snapshotRect Page.updateScrollingState Page.willCheckNavigationPolicy
Playwright.cancelDownload Playwright.close Playwright.closePage Playwright.createContext Playwright.createPage
Playwright.deleteAllCookies Playwright.deleteContext Playwright.downloadCreated
Playwright.downloadFilenameSuggested Playwright.downloadFinished Playwright.enable Playwright.getAllCookies
Playwright.getInfo Playwright.grantFileReadAccess Playwright.navigate Playwright.pageProxyCreated
Playwright.pageProxyDestroyed Playwright.provisionalLoadFailed Playwright.setCookies
Playwright.setDownloadBehavior Playwright.setGeolocationOverride Playwright.setIgnoreCertificateErrors
Playwright.setLanguages Playwright.takePageScreenshot
Runtime.addBinding Runtime.bindingCalled Runtime.callFunctionOn Runtime.enable Runtime.evaluate
Runtime.executionContextCreated Runtime.releaseObject
Screencast.screencastFrame Screencast.screencastFrameAck Screencast.startScreencast Screencast.stopScreencast
Target.activate Target.didCommitProvisionalTarget Target.dispatchMessageFromTarget Target.resume
Target.sendMessageToTarget Target.targetCreated Target.targetDestroyed
Worker.dispatchMessageFromWorker Worker.enable Worker.initialized Worker.sendMessageToWorker
Worker.workerCreated Worker.workerTerminated
""".split()}
browser, core = sys.argv[1], pathlib.Path(sys.argv[2]) / 'packages/playwright-core'
crate, event_enum = {'firefox': ('juggler', 'JugglerEvent'), 'webkit': ('webkit', 'WebKitEvent')}[browser]
wanted = METHODS.get(browser)
src = (core / f'src/server/{browser}/protocol.d.ts').read_text(); out = pathlib.Path(sys.argv[3] if len(sys.argv) > 3 else f'crates/ferridriver-{crate}-proto/src')
tok = re.compile(r'\s+|/\*.*?\*/|//[^\n]*|("(?:[^"\\]|\\.)*"|[A-Za-z_$][\w$.]*|\[\]|[{}()\[\];:?|=,<>])', re.S)
def lex(t):
    pos = 0; res = []
    while pos < len(t):
        m = tok.match(t, pos); assert m, t[pos:pos+60]
        if m.group(1): res.append(m.group(1))
        pos = m.end()
    return res
class P:
    def __init__(s, toks): s.t = toks; s.i = 0
    def peek(s): return s.t[s.i] if s.i < len(s.t) else None
    def next(s): s.i += 1; return s.t[s.i-1]
    def eat(s, x):
        if s.peek() == x: s.i += 1; return True
        return False
    def type(s):
        parts = [s.postfix()]
        while s.eat('|'): parts.append(s.postfix())
        if len(parts) == 1: return parts[0]
        nullable = ('name', 'null') in parts; parts = [p for p in parts if p != ('name', 'null')]
        t = parts[0] if len(parts) == 1 else ('union', parts)
        return ('nullable', t) if nullable else t
    def postfix(s):
        t = s.atom()
        while True:
            if s.eat('[]'): t = ('array', t)
            elif s.peek() == '[' and s.t[s.i+1] == ']': s.i += 2; t = ('array', t)
            else: return t
    def atom(s):
        x = s.next()
        if x == '(':
            t = s.type(); assert s.next() == ')'; return t
        if x == '{':
            f = []
            while not s.eat('}'):
                if s.eat('['):
                    while s.next() != ']': pass
                    assert s.next() == ':'; s.type(); s.eat(';'); return_map = True; assert s.eat('}'); return ('map',)
                n = s.next().strip('"'); opt = s.eat('?'); assert s.next() == ':', n
                f.append((n, opt, s.type())); s.eat(';') or s.eat(',')
            return ('object', f)
        if x[0] == '"': return ('lit', x[1:-1])
        return ('name', x)
types = {}; order = []
start = src.index('export namespace Protocol {'); end = min(src.index(m) for m in ('\n  export type Events =', '\n  export interface Events', '\n  export type EventMap', '\n  export interface CommandParameters') if m in src) + 1
for m in re.finditer(r'  export namespace (\w+) \{\n(.*?)\n  \}\n', src[start:end], re.S):
    dom, body = m.groups()
    p = P(lex(body))
    while p.peek():
        assert p.next() == 'export', p.t[p.i-1:p.i+5]; kind = p.next(); assert kind in ('type', 'interface'); n = p.next(); assert kind == 'interface' or p.next() == '='
        types[(dom, n)] = p.type(); order.append((dom, n)); p.eat(';')
KEY = {'type': 'r#type', 'override': 'r#override', 'where': 'r#where'}
snake = lambda n: KEY.get(r := re.sub(r'(?<=[a-z0-9])(?=[A-Z])', '_', n).lower(), r)
camel = lambda n: (lambda p: p[0] + ''.join(x.title() for x in p[1:]))(re.sub(r'^r#', '', snake(n)).split('_'))
pascal = lambda n: ''.join(w[:1].upper() + w[1:] for w in re.split(r'[^A-Za-z0-9]+', n) if w)
FLOAT = {'x','y','deltaX','deltaY','deltaZ','width','height','latitude','longitude','accuracy','timestamp','deviceScaleFactor','expires','startTime','force','radiusX','radiusY','rotationAngle','deviceWidth','deviceHeight','domainLookupStart','domainLookupEnd','connectStart','secureConnectionStart','connectEnd','requestStart','responseStart','validFrom','validTo','responseEndTime'}
INT32 = {'button','buttons','modifiers','clickCount','keyCode','location','quality','port','status','opcode','lineNumber','columnNumber','size','screencastId','transferSize','encodedBodySize'}
# WebKit's file does not tell whole numbers from others, so one is taken for
# whole only when it is known to be.
WHOLE = {'id','nodeId','EventListenerId','backendNodeId','requestId','executionContextId','contextId','line','column','repeatCount','clickCount','button','buttons','modifiers','keyCode','windowsVirtualKeyCode','nativeVirtualKeyCode','code','status','port','opcode','generation','toolbarHeight','quality','count','overflow','size'}
SCREENS = {'SetScreenSizeOverride', 'SetDeviceMetricsOverride'}
owner = [None]
def number(field):
    if owner[0] in SCREENS and field in ('width', 'height'): return 'i64'
    if browser == 'webkit' and field not in INT32: return 'i64' if field in WHOLE else 'f64'
    return 'f64' if field in FLOAT else ('u32' if field in INT32 else 'i64')
PLAIN = [('name', n) for n in ('string', 'number', 'boolean', 'any')]
NAMED = {}
def shape(t):
    if t[0] == 'object': return ('object', tuple(sorted((n, o, shape(x)) for n, o, x in t[1])))
    if t[0] == 'union': return ('union', tuple(sorted(map(str, t[1]))))
    if t[0] in ('array', 'nullable'): return (t[0], shape(t[1]))
    if t[0] == 'name' and '.' in t[1]:
        d, n = t[1].split('.')[-2:]
        if (d, n) in types and types[(d, n)][0] in ('object', 'union'): return shape(types[(d, n)])
    return t
for (d, n), t in types.items():
    if t[0] in ('object', 'union') and not re.search(r'(Parameters|Payload|ReturnValue)$', n): NAMED.setdefault(shape(t), (d, n))
num = lambda *f: ('object', [(n, False, ('name', 'number')) for n in f])
for t, name in ((num('width', 'height'), ('Browser', 'Size')), (num('x', 'y', 'width', 'height'), ('Page', 'Clip'))):
    if shape(t) not in NAMED: NAMED[shape(t)] = name; types[name] = t
ALIAS = {'SetInitScriptsScript': 'InitScript', 'RemoteObjectUnserializableValue': 'UnserializableValue', 'RemoteObjectType': 'ObjectType', 'RemoteObjectSubtype': 'ObjectSubtype', 'SetDefaultViewportViewport': 'DefaultViewport'}
class Dom:
    def __init__(s, d): s.d = d; s.items = []; s.done = {}
doms = {d: Dom(d) for d, _ in order}
def life(t, d, seen=()):
    """Whether a borrowed form of t holds a reference."""
    k = t[0]
    if k == 'name':
        if t[1] == 'string': return True
        if t[1] in ('number','boolean','any','void'): return False
        return None
    if k in ('array','nullable'): return life(t[1], d)
    if k == 'object': return any(life(x[2], d) for x in t[1])
    return False
def enum(d, name, lits):
    if name in doms[d].done: return name
    doms[d].done[name] = 1
    words = {l: {"none": "None", "-0": "NegZero", "-Infinity": "NegInfinity", "": "Unset"}.get(l) or (pascal(l).capitalize() if l.isupper() and len(l) > 2 else pascal(l)) for l in lits}
    prefix = re.match(r'[A-Z][a-z]*', min(words.values(), key=len))
    if prefix and len(lits) > 1 and all(re.match(prefix[0] + '[A-Z]', w) for w in words.values()): words = {l: w[prefix.end():] for l, w in words.items()}
    var = ''.join(f'  #[serde(rename = "{l}")]\n  {words[l]},\n' for l in lits)
    # The build of WebKit is whichever is newest, and may say more.
    if browser == 'webkit': var += '  /// One this protocol does not have.\n  #[serde(other)]\n  ' + ('Unknown' if 'Unknown' not in words.values() else 'Unlisted') + ',\n'
    doms[d].items.append(f'#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]\npub enum {name} {{\n{var}}}\n'); return name
def rust(t, d, name, field, borrow, known=True):
    k = t[0]
    if known and k in ('object', 'union'):
        at = NAMED.get(shape(t))
        if at:
            r = named(*at); return r if at[0] == d else f'crate::{at[0].lower()}::{r}'
        lits, objects = [x[1] for x in t[1] if x[0] == 'lit'], [x for x in t[1] if x[0] == 'object']
        if k == 'union' and lits and len(objects) == 1:
            name = ALIAS.get(name, name); inner = rust(objects[0], d, 'Viewport', field, False); doms[d].done[name] = 1
            doms[d].items.append('#[derive(Debug, Clone, Serialize, Deserialize)]\npub enum ' + name + ' {\n' + ''.join(f'  #[serde(rename = "{l}")]\n  {pascal(l)},\n' for l in lits) + f'  #[serde(untagged)]\n  Of({inner}),\n}}\n'); return name
        name = ALIAS.get(name, name); own = pascal(field)
        if name.endswith(own + own): name = own
        elif name.startswith('Set' + own) and name.endswith(own): name = own
        while name in {n for x, n in types if x == d}: name += 'Value'
        at = NAMED[shape(t)] = (d, name); types.setdefault(at, t)
        return named(*at)
    if k == 'name':
        n = t[1]
        if n == 'string': return "&'a str" if borrow else 'String'
        if n == 'boolean': return 'bool'
        if n == 'any': return "&'a Value" if borrow else 'Value'
        if n == 'number': return number(field)
        if n == 'void': return None
        dd, nn = n.split('.')[-2:] if '.' in n else (d, n)
        if types[(dd, nn)] in PLAIN: return rust(types[(dd, nn)], d, name, nn[0].lower() + nn[1:], borrow)
        r = named(dd, nn); return r if dd == d else f'crate::{dd.lower()}::{r}'
    if k == 'lit': return enum(d, name, [t[1]])
    if k == 'union':
        if all(x[0] == 'lit' for x in t[1]): return enum(d, name, [x[1] for x in t[1]])
        return "&'a Value" if borrow else 'Value'
    if k == 'array': 
        inner = rust(t[1], d, name[:-1] if name.endswith('s') else name + 'Item', field, False)
        return f"&'a [{inner}]" if borrow else f'Vec<{inner}>'
    if k == 'nullable': return f'Option<{rust(t[1], d, name, field, borrow)}>'
    if k == 'map': return "&'a Value" if borrow else 'Value'
    return struct(d, name, t[1], False)
def named(d, n):
    t = types[(d, n)]
    if t[0] == 'object': return struct(d, n, t[1], False)
    return rust(t, d, n, n, False, False)
def struct(d, name, fields, borrow, extra=''):
    sig = repr(fields) + str(borrow)
    while name in doms[d].done and doms[d].done[name] != sig: name += 'Info'
    if name in doms[d].done: return name
    doms[d].done[name] = sig; lines = []; at = len(doms[d].items); uses = False
    for n, opt, t in fields:
        owner[0] = name
        ty = rust(t, d, pascal(name.replace('Event','')) + pascal(n) if t[0] in ('object','array','union','lit','nullable') else pascal(n), n, borrow)
        if ty == name: ty = f'Box<{ty}>'
        uses |= "'a" in ty
        absent = not borrow and t == ('name', 'any') and name in ('RemoteObject', 'ExceptionDetails', 'CallFunctionArgument')
        if absent: opt = True
        attrs = [] if camel(n) == n else [f'rename = "{n}"']
        if opt: ty = f'Option<{ty}>' ; attrs += (['default', 'deserialize_with = "crate::present"'] if absent else []) + ['skip_serializing_if = "Option::is_none"']
        lines.append(('' if not attrs else f'  #[serde({", ".join(attrs)})]\n') + f'  pub {snake(n)}: {ty},\n')
    plain = lambda x: x[0] == 'array' or x in PLAIN[:3] or x[0] == 'name' and types.get(tuple(x[1].split('.')[-2:]) if '.' in x[1] else (d, x[1])) in PLAIN[:3]
    der = ['Debug', 'Clone'] + ([] if fields and not all(o or borrow and plain(x) or (not borrow and x == ('name', 'any') and name in ('RemoteObject', 'ExceptionDetails', 'CallFunctionArgument')) for _, o, x in fields) else ['Default']) + (['Serialize'] if borrow else ['Serialize', 'Deserialize'])
    body = '{\n' + ''.join(lines) + '}' if lines else '{}'
    ids = lines and (len(fields) > 2 and all(n.endswith('Id') for n, _, _ in fields) or any(snake(n).startswith(snake(name) + '_') or snake(n).endswith('_' + snake(name)) for n, _, _ in fields))
    lint = '#[expect(clippy::struct_field_names, reason = "these are the names of the protocol")]\n' if ids else ''
    doms[d].items.append(lint + f'#[derive({", ".join(der)})]\n#[serde(rename_all = "camelCase")]\npub struct {name}{"<" + chr(39) + "a>" if uses else ""} {body}\n')
    if extra: doms[d].items.append(extra.replace('NAME', name + ("<'_>" if uses else '')))
    return name
events = []
asked = lambda d, m: wanted is None or f'{d}.{m}' in wanted
for d, n in order:
    if n.endswith('Parameters') and asked(d, n[:-10]):
        m = n[:-10]; t = types[(d, n)]; f = t[1] if t[0] == 'object' else []
        r = types[(d, m + 'ReturnValue')]
        resp = 'EmptyResponse' if r[0] != 'object' or not r[1] else struct(d, pascal(m) + 'Response', r[1], False)
        struct(d, pascal(m), f, True, f'impl Command for NAME {{\n  const METHOD: &\'static str = "{d}.{m}";\n  type Response = {resp};\n}}\n')
    elif n.endswith('Payload') and asked(d, n[:-7]):
        e = n[:-7]; t = types[(d, n)]; f = t[1] if t[0] == 'object' else []
        events.append((d, e, struct(d, pascal(e) + 'Event', f, False) if f else None))
BIG = {'requestWillBeSent', 'responseReceived'} if browser == 'webkit' else set()
held = lambda d, e, t: f'Box<{d.lower()}::{t}>' if e in BIG else f'{d.lower()}::{t}'
if wanted:
    known = {f'{d}.{n[:-10]}' for d, n in order if n.endswith('Parameters')} | {f'{d}.{n[:-7]}' for d, n in order if n.endswith('Payload')}
    print('unknown:', sorted(set(wanted) - known))
doms = {d: D for d, D in doms.items() if D.items}
for d, D in doms.items():
    text = '\n'.join(D.items); use = [x for x in ('Command', 'EmptyResponse') if re.search(rf'\b{x}\b', text)]
    head = f'//! The `{d}` domain.\n\nuse serde::{{{"Deserialize, " if "Deserialize" in text else ""}Serialize}};\n' + ('use serde_json::Value;\n' if 'Value' in re.sub(r'\w+Value|Value\w+', '', text) else '') + (f'\nuse crate::{use[0]};\n' if len(use) == 1 else f'\nuse crate::{{{", ".join(use)}}};\n' if use else '')
    head = head.replace('{Serialize}', 'Serialize')
    (out / f'{d.lower()}.rs').write_text(head + '\n' + text)
var = lambda d, e: pascal(d) + pascal(e)
ev = '//! What the browser and its pages tell of.\n\nuse crate::{' + ', '.join(sorted({d.lower() for d, _, t in events if t})) + '};\n\n/// An event by its name, with what it says.\n#[derive(Debug, Clone)]\npub enum ' + event_enum + ' {\n' + ''.join(f'  {var(d,e)}' + (f'({held(d, e, t)})' if t else '') + ',\n' for d, e, t in events) + '}\n\nimpl ' + event_enum + ' {\n  /// The event a notification is. `None` for one this protocol does not\n  /// have.\n  ///\n  /// # Errors\n  /// When it does not say what the protocol has it say.\n  pub fn parse(method: &str, params: &[u8]) -> Result<Option<Self>, serde_json::Error> {\n    Ok(Some(match method {\n' + ''.join(f'      "{d}.{e}" => ' + (f'Self::{var(d,e)}(serde_json::from_slice(params)?)' if t else f'Self::{var(d,e)}') + ',\n' for d, e, t in events) + '      _ => return Ok(None),\n    }))\n  }\n}\n'
(out / 'events.rs').write_text(ev)
if browser == 'firefox':
    build = next(b['revision'] for b in json.loads((core / 'browsers.json').read_text())['browsers'] if b['name'] == 'firefox')
    (out / 'revision.rs').write_text(f'/// The build of Playwright\'s Firefox this protocol is that of.\npub const FIREFOX_BUILD: &str = "{build}";\n')
print(len(events), 'events', sum(n.endswith('Parameters') and asked(d, n[:-10]) for d, n in order), 'commands', list(doms))
