// WebdriverIO's chainable promise: awaitable, and callable as what it
// resolves to (`browser.findByRole$('button').click()`, `el.$(fn).getText()`).

export function chainable<T>(promise: Promise<T>, fallback?: () => unknown): T {
  return new Proxy(promise, {
    get(target, prop) {
      if (prop === 'then' || prop === 'catch' || prop === 'finally') {
        const fn = (target as unknown as Record<string | symbol, (...a: unknown[]) => unknown>)[prop]!;
        return fn.bind(target);
      }
      return (...args: unknown[]) =>
        chainable(
          target.then((value) => {
            const receiver = value == null && fallback ? fallback() : value;
            if (receiver == null) {
              throw new Error(`cannot call ${String(prop)} on ${String(receiver)} query result`);
            }
            const method = (receiver as Record<string | symbol, unknown>)[prop];
            if (typeof method !== 'function') throw new Error(`${String(prop)} is not a function on the query result`);
            return (method as (...a: unknown[]) => unknown).apply(receiver, args);
          }),
        );
    },
  }) as unknown as T;
}
