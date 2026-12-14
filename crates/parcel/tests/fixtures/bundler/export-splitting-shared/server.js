import {loader} from './route';
export let token, fn;
export async function load() {
  const result = await loader();
  token = result[1];
  fn = result[2];
  return result[0];
}
