// WebdriverIO's chainable promise: awaitable, and callable as what it
// resolves to (`browser.findByRole$('button').click()`, `el.$(fn).getText()`).

export function chainable<T>(promise: Promise<T>): T {
  return new Proxy(promise, {
    get(target, prop) {
      if (prop === 'then' || prop === 'catch' || prop === 'finally') {
        const fn = (target as unknown as Record<string | symbol, (...a: unknown[]) => unknown>)[prop]!;
        return fn.bind(target);
      }
      return (...args: unknown[]) =>
        chainable(
          target.then((value) => {
            const method = (value as Record<string | symbol, unknown>)[prop];
            if (typeof method !== 'function') throw new Error(`${String(prop)} is not a function on the query result`);
            return (method as (...a: unknown[]) => unknown).apply(value, args);
          }),
        );
    },
  }) as unknown as T;
}
