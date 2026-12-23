// What `globalSetup` and `globalTeardown` modules run through. `exported` is
// a module's default export.
const inherited = { ...process.env };
process.env = new Proxy({ ...inherited }, {
  set: (env, name, value) => Reflect.set(env, name, String(value)),
});

const undo = [];

function hook(file, exported) {
  if (exported && typeof exported === 'object' && 'default' in exported)
    exported = exported.default;
  if (typeof exported !== 'function')
    throw new Error(`${file}: file must export a single function.`);
  return exported;
}

export async function setUp(index, file, exported, config) {
  undo[index] = await hook(file, exported)(config);
  return JSON.stringify(Object.entries(process.env).filter(([name, value]) => inherited[name] !== value));
}

export async function undoSetUp(index) {
  const result = undo[index];
  undo[index] = undefined;
  if (typeof result === 'function')
    await result();
}

export async function tearDown(index, file, exported, config) {
  await hook(file, exported)(config);
}
