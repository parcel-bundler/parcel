import {right} from './route';
import {other} from './ignored';
export default () => (other(), right());
