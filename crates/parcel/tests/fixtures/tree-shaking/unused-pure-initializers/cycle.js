import {once} from './utils.js';
export const name = 'cycle';
export const a = /* @__PURE__ */ once(() => b());
export const b = /* @__PURE__ */ once(() => a());
export const self = /* @__PURE__ */ once(() => self);
export function getView() {
  return view;
}
export const view = /* @__PURE__ */ once(() => new View());
export class View {
  parent = view;
  render() {
    return getView();
  }
}
