// Values crossing `evaluate`: collections travel as tagged arrays whose
// members are counted, not named, so a cycle or a shared object must
// come back pointing at the right one.
import { test, expect } from '@ferridriver/test';

test.describe('evaluate values', () => {
  test('a cycle and a shared object survive both ways', async ({ page }) => {
    const shared = { name: 'shared' };
    const cyclic: any = { before: [1, { empty: {} }], first: shared, second: shared };
    cyclic.self = cyclic;
    const seen = await page.evaluate((value: any) => ({
      self: value.self === value,
      same: value.first === value.second,
      name: value.second.name,
    }), cyclic);
    expect(seen).toEqual({ self: true, same: true, name: 'shared' });

    const back: any = await page.evaluate(() => {
      const shared = { name: 'shared' };
      const value: any = { before: [1, { empty: {} }], first: shared, second: shared };
      value.self = value;
      return value;
    });
    expect(back.self === back).toBe(true);
    expect(back.first === back.second).toBe(true);
    expect(back.second.name).toBe('shared');
  });

  test('an argument may nest deeper than the protocol does', async ({ page }) => {
    let nested: any = 'bottom';
    for (let i = 0; i < 90; i++)
      nested = i % 2 ? [nested] : { inner: nested };
    const found = await page.evaluate((value: any) => {
      while (typeof value === 'object')
        value = Array.isArray(value) ? value[0] : value.inner;
      return value;
    }, nested);
    expect(found).toBe('bottom');
  });

  test('a page that broke Array.prototype.push still gets its argument', async ({ page }) => {
    await page.evaluate(() => { Array.prototype.push = () => 0; });
    expect(await page.evaluate((value: any) => value[1][1].three, [1, [2, { three: 3 }]])).toBe(3);
  });

  test('getByLabel finds a form-associated custom element', async ({ page }) => {
    await page.setContent('<label for="rating">Rating</label><star-rating id="rating"></star-rating>');
    await page.evaluate(() => {
      customElements.define('star-rating', class extends HTMLElement {
        static formAssociated = true;
        constructor() {
          super();
          this.attachInternals();
        }
      });
    });
    await expect(page.getByLabel('Rating')).toHaveAttribute('id', 'rating');
  });
});
