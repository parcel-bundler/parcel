import {create, wrap} from './factory';
globalThis.log = [];
export class View {
  render() { return 'view only'; }
}
export const action = /*#__PURE__*/ create(async () => 'action only');
export const unused = /*@__PURE__*/ wrap('unused factory');
class Token {
  constructor(value) { this.value = value; }
}
export const token = /*@__PURE__*/ new Token('token only');
function consume(value) { return value; }
const result = /*#__PURE__*/ consume(globalThis.log.push('argument'));
