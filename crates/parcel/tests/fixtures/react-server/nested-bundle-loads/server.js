export {Button} from './Button.jsx';
export async function load() {
  let {value} = await import('./lazy.js');
  return value;
}
