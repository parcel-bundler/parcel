import {memo} from './memo';
export const load = () => 'identifier load';
function Page() {
  return 'identifier page';
}
export default /*#__PURE__*/ memo(Page);
