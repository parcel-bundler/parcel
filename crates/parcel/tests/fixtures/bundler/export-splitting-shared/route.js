import {read, format, normalize} from './helpers';
const prefix = 'User: ';
const token = {scope: ['shared object']};
function getName(user) { return prefix + normalize(user.name); }
export async function loader() {
  return [getName(await read()), token, getName];
}
export function Component(user) {
  return [format(getName(user)), token, getName];
}
export const unused = 'unused binding';
