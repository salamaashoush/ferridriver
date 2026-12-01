// WebdriverIO 7 step definitions, written as a WDIO suite writes them: the
// cucumber-js signature, `browser`/`$`/`$$`/`expect` as globals, the
// testing-library queries installed by `setupBrowser`.

import { Given, Then, When } from 'cucumber';
import { setupBrowser } from '@testing-library/webdriverio';
import { UNICODE_CHARACTERS } from '@wdio/utils';

setupBrowser(browser);

function assert(condition: unknown, message: string): void {
  if (!condition) throw new Error(message);
}

Given('I open the fixture', async function () {
  await browser.url('/index.html');
});

Then('{string} is not displayed but exists', async function (sel: string) {
  assert(!(await $(sel).isDisplayed()), `${sel} displayed`);
  assert(await $(sel).isExisting(), `${sel} missing`);
});

Then('{string} is not displayed', async function (sel: string) {
  assert((await $(sel).isDisplayed()) === false, `${sel} displayed`);
});

Then('{string} is displayed', async function (sel: string) {
  await $(sel).waitForDisplayed({ timeout: 2000 });
});

Then('{string} is clickable and {string} is not enabled', async function (a: string, b: string) {
  assert(await $(a).isClickable(), `${a} not clickable`);
  assert(!(await $(b).isEnabled()), `${b} enabled`);
});

Then('{string} has text {string}', async function (sel: string, text: string) {
  const actual = await $(sel).getText();
  assert(actual === text, `${sel} text ${JSON.stringify(actual)} != ${JSON.stringify(text)}`);
});

Then('{string} is displayed but not in the viewport', async function (sel: string) {
  assert(await $(sel).isDisplayed(), `${sel} hidden`);
  assert(!(await $(sel).isDisplayedInViewport()), `${sel} in viewport`);
});

When('I click {string}', async function (sel: string) {
  await $(sel).click();
});

Then('the link {string} exists', async function (sel: string) {
  assert((await $(sel).getTagName()) === 'a', `${sel} is not a link`);
});

Then('the element {string} exists', async function (sel: string) {
  assert(await $(sel).isExisting(), `${sel} missing`);
});

When('I set {string} to {string}', async function (sel: string, value: string) {
  await $(sel).setValue(value);
});

When('I add {string} to {string}', async function (value: string, sel: string) {
  await $(sel).addValue(value);
});

Then('{string} has value {string}', async function (sel: string, value: string) {
  const actual = await $(sel).getValue();
  assert(actual === value, `${sel} value ${JSON.stringify(actual)}`);
});

When('I select {string} by visible text in {string}', async function (text: string, sel: string) {
  await $(sel).selectByIndex(0);
  await $(sel).selectByVisibleText(text);
});

When('I select attribute {string} {string} in {string}', async function (attr: string, value: string, sel: string) {
  await $(sel).selectByIndex(0);
  await $(sel).selectByAttribute(attr, value);
});

Then('{string} is selected', async function (sel: string) {
  assert(await $(sel).isSelected(), `${sel} not selected`);
});

When('I upload {string} into {string}', async function (file: string, sel: string) {
  const remote = await browser.uploadFile(file);
  await $(sel).addValue(remote);
});

Then('{string} holds a file named {string}', async function (sel: string, name: string) {
  const names = await browser.execute((el: HTMLInputElement) => Array.from(el.files ?? []).map((f) => f.name), $(sel));
  assert(JSON.stringify(names) === JSON.stringify([name]), `files ${JSON.stringify(names)}`);
});

Then('{string} has {int} elements', async function (sel: string, n: number) {
  const els = await $$(sel);
  assert(els.length === n, `${els.length} elements`);
});

Then('the texts of {string} are {string}', async function (sel: string, joined: string) {
  const texts = await $$(sel).map((el) => el.getText());
  assert(texts.join(',') === joined, texts.join(','));
});

Then('the second {string} says {string}', async function (sel: string, text: string) {
  const els = await $$(sel);
  assert((await els[1].getText()) === text, 'second element text');
});

Then(
  'indexing {string} before awaiting it reads {string}, counts {int} and finds nothing past the end',
  async function (sel: string, text: string, n: number) {
    assert((await $$(sel)[1].getText()) === text, 'chained element text');
    assert((await $$(sel).length) === n, 'chained length');
    assert((await $$(sel)[n]) === undefined, 'past the end');
    assert((await $$(sel)[n].isExisting()) === false, 'out-of-bounds isExisting');
    assert((await $$(sel).at(-1).getText()) === 'three', 'negative at() index');
    const iterated: string[] = [];
    for await (const el of $$(sel)) iterated.push(await el.getText());
    assert(iterated.length === n && iterated[1] === text, 'async iteration');
  },
);

Then('a selector chained from {string} may name {string} itself', async function (scope: string, self: string) {
  const target = await $(scope).$(`${self} .slot-target`);
  assert((await target.getText()) === 'A', 'querySelectorAll semantics from the element');
});

Then('{string} has {int} children', async function (sel: string, n: number) {
  await expect($(sel)).toHaveChildren(n);
});

When('I click {string} at {int}, {int} from its center', async function (sel: string, x: number, y: number) {
  await $(sel).click({ x, y });
});

When('I move to {string} at {int}, {int} and press', async function (sel: string, x: number, y: number) {
  await $(sel).moveTo({ xOffset: x, yOffset: y });
  await browser.performActions([
    { type: 'pointer', id: 'mouse', parameters: { pointerType: 'mouse' }, actions: [{ type: 'pointerDown', button: 0 }, { type: 'pointerUp', button: 0 }] },
  ]);
  await browser.releaseActions();
});

Then('{string} was pressed at {word}', async function (sel: string, at: string) {
  const actual = await $(sel).getAttribute('data-at');
  assert(actual === at, `pressed at ${actual}`);
});

Then('{string} has background {string}', async function (sel: string, hex: string) {
  const { parsed, value } = await $(sel).getCSSProperty('background-color');
  assert(parsed.hex === hex, `hex ${String(parsed.hex)}`);
  assert(value === 'rgba(10,20,30,1)', `value ${String(value)}`);
});

Then('{string} is {int} by {int}', async function (sel: string, w: number, h: number) {
  assert((await $(sel).getSize('width')) === w, 'width');
  const size = (await $(sel).getSize()) as { width: number; height: number };
  assert(size.height === h, 'height');
});

When('I press Control and a', async function () {
  await browser.keys([UNICODE_CHARACTERS.Control, 'a']);
});

When('I clear {string} the way a suite on this platform does', async function (sel: string) {
  await $(sel).click();
  const selectAll = process.platform === 'darwin' ? UNICODE_CHARACTERS.Command : UNICODE_CHARACTERS.Control;
  await browser.keys([selectAll, 'a']);
  await browser.keys([UNICODE_CHARACTERS.Backspace]);
});

// A suite tells `I open link from (seen )?mail` apart with `seen != null`,
// as cucumber-js hands it `null` for the group that did not match.
Then(/^a regex step (passes|leaves) its (matched )?(?:unmatched )?optional group (?:null|as text)$/, function (
  verb: string,
  matched: string | null,
) {
  if (verb === 'leaves') assert(matched === null, `unmatched group: ${JSON.stringify(matched)}`);
  else assert(matched === 'matched ', `matched group: ${JSON.stringify(matched)}`);
});

Then('the keys log reads {string}', async function (text: string) {
  await browser.waitUntil(async () => (await $('#keys').getText()) === text, { timeout: 2000, timeoutMsg: 'keys log' });
});

Then('execute returns the tag names of {string} and {string}', async function (a: string, b: string) {
  const tags = await browser.execute(function (x: Element, y: Element) {
    return x.tagName + '+' + y.tagName + '+' + arguments.length;
  }, $(a), $(b));
  assert(tags === 'BUTTON+INPUT+2', String(tags));
  const fromString = await browser.execute('return arguments[0] * 2', 4);
  assert(fromString === 8, String(fromString));
});

Then('executeAsync doubles {int}', async function (n: number) {
  const doubled = await browser.executeAsync((value: number, done: (v: number) => void) => {
    setTimeout(() => done(value * 2), 10);
  }, n);
  assert(doubled === n * 2, String(doubled));
});

When('I switch to the frame {string}', async function (sel: string) {
  await browser.switchToFrame(await $(sel));
});

When('I switch to the top frame', async function () {
  await browser.switchToFrame(null);
});

When('I open {string} in a new window', async function (path: string) {
  await browser.newWindow(path);
});

Then('the title is {string}', async function (title: string) {
  await expect(browser).toHaveTitle(title);
});

Then('there are {int} windows', async function (n: number) {
  assert((await browser.getWindowHandles()).length === n, 'window count');
});

When('I switch back to the first window', async function () {
  const [first] = await browser.getWindowHandles();
  await browser.switchToWindow(first!);
});

Then('findByRole button {string} is found', async function (name: string) {
  const el = await browser.findByRole('button', { name });
  assert((await el.getAttribute('id')) === 'go', 'wrong button');
});

Then('getByText {string} finds {string}', async function (text: string, sel: string) {
  const el = await browser.getByText(text);
  assert((await el.getAttribute('id')) === sel.slice(1), 'wrong element');
});

Then('queryByText {string} is null', async function (text: string) {
  expect(await browser.queryByText(text)).toBeNull();
});

Then('findByLabelText {string} has value {string}', async function (label: string, value: string) {
  const el = await browser.findByLabelText(label);
  assert((await el.getValue()) === value, 'label value');
});

Then('getByPlaceholderText {string} exists', async function (text: string) {
  const el = await browser.getByPlaceholderText(text);
  assert((await el.getAttribute('id')) === 'name', 'placeholder');
});

Then('getByTestId {string} has text {string}', async function (id: string, text: string) {
  const el = await browser.getByTestId(id);
  assert((await el.getText()) === text, 'test id text');
});

Then('findByRole$ button {string} clicks through', async function (name: string) {
  await browser.findByRole$('button', { name }).click();
  await expect($('#out')).toHaveText('clicked');
});

Then('within {string} getAllByRole listitem finds {int}', async function (sel: string, n: number) {
  const { getAllByRole } = (await import('@testing-library/webdriverio')).within(await $(sel));
  assert((await getAllByRole('listitem')).length === n, 'within');
});

Then('expect matchers pass on the fixture', async function () {
  await expect($('#go')).toBeDisplayed();
  await expect($('#hidden')).not.toBeDisplayed();
  await expect($('#hidden')).toExist();
  await expect($('#missing')).not.toBePresent();
  await expect($('#disabled')).toBeDisabled();
  await expect($('#go')).toHaveAttribute('aria-label', 'Go now');
  await expect($('#pad')).toHaveElementClass('target');
  await expect($('#mixed')).toHaveTextContaining('Save');
  await expect($('#name')).toHaveValue('initial');
  await expect($$('#list li')).toBeElementsArrayOfSize(3);
  await expect(browser).toHaveUrlContaining('index.html');
  expect(1 + 1).toBe(2);
  expect([1, 2]).toEqual([1, 2]);
});

Then('a failing matcher reports the selector', async function () {
  let message = '';
  try {
    await expect($('#go')).toHaveText('nope', { wait: 200 });
  } catch (e) {
    message = (e as Error).message;
  }
  assert(message.includes('$(`#go`)') && message.includes('"nope"'), `message: ${message}`);
});

Then('expect awaits chainable and pending subjects', async function () {
  await expect(browser.findByRole$('button', { name: 'Go now' })).toHaveAttribute('id', 'go');
  await expect($$('#list li')).toBeElementsArrayOfSize(3);
  await expect($$('#nothing-here')).toBeElementsArrayOfSize(0);
  await expect(browser.getByRole$('button', { name: 'Nope' })).toBeDisabled();
  expect(expect.objectContaining({ a: 1 })).toBeDefined();
  await expect(Promise.resolve(2)).resolves.toBe(2);
});

Then('WebDriver attribute and Jest-matcher semantics hold', async function () {
  expect(await $('#disabled').getAttribute('disabled')).toBe('true');
  expect(await $('#go').getAttribute('disabled')).toBeNull();
  const el = await $('#go');
  expect(el).toBeDefined();
  expect(el).not.toBeUndefined();
  await expect(browser.queryByRole$('region', { name: 'Absent' })).not.toBePresent();
});

Then('function selectors find what the function returns', async function () {
  const list = await $('#list');
  const first = list.$(function (this: HTMLElement) {
    return this.firstElementChild as HTMLElement;
  });
  if ((await first.getText()) !== 'one') throw new Error('element-scoped function selector');
  const heading = await $(() => document.querySelector('h1'));
  if ((await heading.getText()) !== 'Fixture') throw new Error('browser-scoped function selector');
  const items = await $$(() => document.querySelectorAll('#list li'));
  if (items.length !== 3) throw new Error(`function $$ found ${items.length}`);
  const none = await $(() => null);
  if (await none.isExisting()) throw new Error('a function returning null exists');
  const tag = await browser.execute(
    (el: Element) => el.tagName,
    list.$(function (this: HTMLElement) {
      return this;
    }),
  );
  if (tag !== 'UL') throw new Error(`chainable passed to execute: ${tag}`);
});

Then('clicks follow WebDriver Element Click', async function () {
  await $('#pulsing').click();
  if ((await $('#pulsing').getAttribute('data-clicked')) !== 'yes') throw new Error('an animated element was not clicked');
  let message = '';
  try {
    await $('#under').click();
  } catch (e) {
    message = (e as Error).message;
  }
  if (!message.includes('element click intercepted') || !message.includes('id="cover"')) throw new Error(`intercept: ${message}`);
  // Scrolled to the panel's bottom edge, the button would sit under the sticky footer.
  await $('#mid-panel').click();
  if ((await $('#mid-panel').getAttribute('data-clicked')) !== 'yes') throw new Error('a button in a scrolled panel was not clicked');
});
