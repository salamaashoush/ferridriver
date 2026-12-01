import { Then } from 'cucumber';

let scenariosInThisModule = 0;

Then('this module has run {int} scenario(s) of this feature', function (n: number) {
  scenariosInThisModule += 1;
  if (scenariosInThisModule !== n) throw new Error(`module state carried over: ${scenariosInThisModule} != ${n}`);
});
