// Ported from Playwright's tests/library/browsercontext-basic.spec.ts:
// a context made with `locateOnlyVisible` has locators that see only what
// a user sees, while methods that take a selector stay as they are.
import { test, expect } from '@ferridriver/test';

const content = `
  <section hidden><button data-testid="save">Save</button></section>
  <section style="display: contents">
    <button data-testid="save" onclick="this.textContent = 'Saved'">Save<span hidden>marker</span></button>
  </section>
  <iframe srcdoc="<button hidden>Save</button><button>Save</button>"></iframe>
`;

test('without it a locator finds hidden elements too', async ({ page }) => {
  await page.setContent(content);
  await expect(page.getByTestId('save')).toHaveCount(2);
  await expect(page.getByTestId('save').click()).rejects.toThrow('strict mode violation');
});

test.describe('locateOnlyVisible', () => {
  test.use({ locateOnlyVisible: true });

  test('locators find and count visible elements', async ({ page }) => {
    await page.setContent(content);
    const save = page.getByTestId('save');
    await expect(save).toHaveCount(1);
    expect(await save.count()).toBe(1);
    expect(await save.allTextContents()).toEqual(['Savemarker']);
    const [onlySave] = await save.all();
    await expect(onlySave).toHaveText('Savemarker');
    await expect(save.first()).toHaveText('Savemarker');
    await expect(save.last()).toHaveText('Savemarker');
    await expect(page.locator('section').first().getByTestId('save')).toHaveCount(1);
    await expect(page.locator('body').filter({ has: save.first().getByText('marker') })).toHaveCount(1);
    await expect(page.locator('button >> nth=0')).toHaveText('Savemarker');
    await expect(page.locator('section').locator(save)).toHaveCount(1);
    await expect(save.filter({ has: page.getByText('marker') })).toHaveCount(1);
    await expect(save.and(page.locator('button')).or(page.locator('missing'))).toHaveCount(1);
    await expect(save.describe('save button')).toHaveText('Savemarker');
    expect(await save.elementHandles()).toHaveLength(1);
    await save.click();
    await expect(save).toHaveText('Saved');
  });

  test('inside a frame as well', async ({ page }) => {
    await page.setContent(content);
    const frame = page.frameLocator('iframe');
    await expect(frame.getByText('Save')).toHaveCount(1);
    await expect(frame.first().getByText('Save').first()).toHaveCount(1);
    expect(await frame.getByText('Save').elementHandles()).toHaveLength(1);
    await expect(page.locator('iframe').contentFrame().locator(page.getByText('Save'))).toHaveCount(1);
  });

  test('what asks for hidden elements still gets them', async ({ page }) => {
    await page.setContent(content);
    const save = page.getByTestId('save');
    await expect(page.locator('section[hidden]')).toBeHidden();
    await page.locator('section[hidden]').waitFor({ state: 'hidden' });
    expect(await page.$$('button')).toHaveLength(2);
    expect(await page.textContent('button')).toBe('Save');
    await expect(save.filter({ visible: false })).toHaveCount(1);
    await expect(save.filter({ visible: false }).first()).toHaveCount(1);
    await expect(save.filter({ visible: false }).describe('hidden save').first()).toHaveCount(1);

    await page.setContent('<input type="file" hidden>');
    const input = page.locator('input').filter({ visible: false });
    await input.setInputFiles({ name: 'file.txt', mimeType: 'text/plain', buffer: Buffer.from('contents') });
    expect(await input.evaluate((element: any) => element.files[0].name)).toBe('file.txt');
  });
});
